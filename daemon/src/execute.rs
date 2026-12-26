use std::{
    future::Future,
    path::PathBuf,
    rc::Rc,
    time::{Duration, SystemTime},
};

use anyhow::{Result, anyhow, bail};
use stardust_core::{
    Action, DiffStat, FixLoop, Problem,
    run::{Outcome as Ending, Report},
};
use stardust_runtime::{
    problem::{Because, describe},
    run::{Job, Limits, Outcome, RunEvent, RunRequest},
};
use stardust_texts::t;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backend::{Backend, Target},
    engine::{Key, Msg},
    prompt::FixPrompt,
    scribe::Scribe,
    store::Segment,
    text::{clip, clip_start},
};

const RELAY_EVERY: Duration = Duration::from_millis(200);
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const MAX_STEPS_PER_BATCH: usize = 20;
const MAX_SAID_PER_BATCH: usize = 256 * 1024;
const MAX_FIX_SUMMARY_BYTES: usize = 2 * 1024;
const TAIL_LINES: u32 = 200;

pub struct Task {
    pub target: Target,
    pub path: PathBuf,
    pub branch: String,
    pub reuse: bool,
    pub stale: Option<PathBuf>,
    pub parents: Vec<String>,
    pub base: String,
    pub name: String,
    pub message: String,
    pub work: Work,
    pub run_name: String,
    pub logs: PathBuf,
    pub limits: Limits,
    pub git_limit: Duration,
}

pub enum Work {
    Gate,
    Agent { prompt: String, engine: stardust_core::Engine, may_ask: bool, read_only: bool },
    Command { run: String, fix: Option<(FixLoop, FixPrompt)> },
}

pub enum Finish {
    Done { base: String, commit: String, diff: DiffStat, summary: String },
    Asks(Vec<String>),
}

#[derive(Debug, Default)]
pub struct Batch {
    pub segment: Option<Segment>,
    pub reports: Vec<Report>,
    pub log_lines: Option<u64>,
    pub omitted: bool,
}

pub async fn execute<B: Backend>(
    backend: Rc<B>,
    task: Task,
    attempt: u32,
    key: Key,
    tx: mpsc::Sender<Msg>,
    cancel: CancellationToken,
) -> Result<Finish> {
    let Task { target, path, branch, parents, base, git_limit, .. } = &task;
    let git = |action| Git { action, limit: *git_limit, cancel: &cancel };
    if let Some(stale) = &task.stale {
        git(Action::RetireWorktree).run(backend.remove(target, stale, branch)).await?;
    }
    let git_prepare = git(Action::PrepareWorktree);
    let worktree = if task.reuse {
        git_prepare
            .run(backend.reuse(target, path, branch, &parents[0]))
            .await
            .because(Problem::CannotReuse)?
    } else {
        git_prepare.run(backend.prepare(target, path, branch, parents)).await?
    };

    let step = key.1.as_str().try_into().expect("cabe: el del nodo es más estricto");
    let mut scribe = Scribe::new(step, attempt);
    let reporter = Reporter { key, attempt, tx };
    let runner = Runner { backend: &*backend, task: &task, cancel: &cancel, reporter };
    let (summary, read_only) = match &task.work {
        Work::Gate => {
            let commit = worktree.base;
            let stat = backend.diff_stat(target, base, &commit);
            let diff = git(Action::CompareCommits).run(stat).await?;
            return Ok(Finish::Done { base: base.clone(), commit, diff, summary: String::new() });
        }
        Work::Agent { prompt, engine, may_ask, read_only } => {
            let job =
                Job::Agent { prompt: prompt.clone(), engine: engine.clone(), may_ask: *may_ask };
            match runner.run(&mut scribe, "", None, job).await?.0 {
                Outcome::Done(summary) => (summary, *read_only),
                Outcome::Asks(questions) if *may_ask => return Ok(Finish::Asks(questions)),
                Outcome::Asks(_) => bail!(Problem::UnexpectedQuestions),
                Outcome::Failed { code, tail } => {
                    bail!(Problem::CommandEnded { code: Some(code), fixes: 0, tail })
                }
            }
        }
        Work::Command { run, fix } => {
            (runner.command(&mut scribe, run, fix.as_ref()).await?, false)
        }
    };
    if cancel.is_cancelled() {
        bail!(Problem::Cancelled);
    }
    if read_only {
        let base = worktree.base;
        return Ok(Finish::Done { commit: base.clone(), base, diff: DiffStat::default(), summary });
    }
    let done =
        git(Action::SaveChanges).run(backend.commit(target, &worktree, &task.message)).await?;
    Ok(Finish::Done { base: worktree.base, commit: done.commit, diff: done.diff, summary })
}

struct Git<'a> {
    action: Action,
    limit: Duration,
    cancel: &'a CancellationToken,
}

impl Git<'_> {
    async fn run<T>(self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let expired = async {
            self.cancel.cancelled().await;
            sleep(CANCEL_GRACE).await;
        };
        let result = tokio::select! {
            result = limited(self.limit, self.action, work) => result,
            () = expired => Err(anyhow!(Problem::Cancelled)),
        };
        if self.cancel.is_cancelled() { Err(anyhow!(Problem::Cancelled)) } else { result }
    }
}

pub async fn limited<T>(
    limit: Duration,
    action: Action,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let late = |_| Err(anyhow!(Problem::NoAnswer { action, secs: limit.as_secs() }));
    timeout(limit, work).await.unwrap_or_else(late)
}

struct Runner<'a, B> {
    backend: &'a B,
    task: &'a Task,
    cancel: &'a CancellationToken,
    reporter: Reporter,
}

impl<B: Backend> Runner<'_, B> {
    async fn run(
        &self,
        scribe: &mut Scribe,
        suffix: &str,
        title: Option<String>,
        job: Job,
    ) -> Result<(Outcome, Segment)> {
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        let read_only = matches!(self.task.work, Work::Agent { read_only: true, .. });
        let name = format!("{}{suffix}", self.task.run_name);
        let log_path = self.task.logs.join(format!("{name}.log"));
        let mut segment = Segment { title, path: log_path.clone(), lines: 0 };
        let reports = match &job {
            Job::Agent { prompt, .. } => scribe.asked(prompt),
            Job::Command { .. } => vec![],
        };
        let segment_now = Some(segment.clone());
        self.reporter.send(Batch { segment: segment_now, reports, ..Batch::default() }).await;
        let request = RunRequest {
            name,
            job,
            worktree: self.task.path.clone(),
            repo: self.task.target.repo.clone(),
            log_path,
            limits: self.task.limits,
            read_only,
        };
        let (events, received) = mpsc::channel(64);
        let run = self.backend.run(request, events, self.cancel.clone());
        let (outcome, lines) = tokio::join!(run, self.reporter.relay(scribe, received));
        segment.lines = lines;
        Ok((outcome?, segment))
    }

    async fn command(
        &self,
        scribe: &mut Scribe,
        run: &str,
        fix: Option<&(FixLoop, FixPrompt)>,
    ) -> Result<String> {
        let fix = fix.filter(|(l, _)| l.max_attempts > 0);
        let max = fix.map_or(0, |(l, _)| l.max_attempts);
        let mut fixes: Vec<String> = vec![];
        loop {
            let round = fixes.len() + 1;
            let title = fix.map(|_| t!(attempt.title, name = self.task.name, round = round));
            let step = format!("intento-{round}");
            if let Some(title) = &title {
                let (id, tool, detail) = (step.clone(), title.clone(), run.to_owned());
                let started = RunEvent::StepStarted { id, tool, detail };
                self.reporter.tell(scribe.hear(started)).await;
            }
            let suffix = if round == 1 { String::new() } else { format!("-r{round}") };
            let job = Job::Command { run: run.to_owned() };
            let (outcome, log) = self.run(scribe, &suffix, title, job).await?;
            let failed = !matches!(outcome, Outcome::Done(_));
            self.reporter.tell(scribe.hear(RunEvent::StepEnded { id: step, failed })).await;
            let (code, tail) = match outcome {
                Outcome::Done(tail) => return Ok(command_summary(&fixes, &tail)),
                Outcome::Failed { code, tail } => (code, tail),
                Outcome::Asks(_) => bail!(Problem::UnexpectedQuestions),
            };
            let Some((spec, prompt)) = fix.filter(|_| fixes.len() < usize::from(max)) else {
                bail!(Problem::CommandEnded { code: Some(code), fixes: max.into(), tail });
            };

            let title = t!(attempt.fix, round = round);
            let (mut fixer, started) = scribe.child(&title, &spec.engine);
            self.reporter.tell(started).await;
            let output = self.output(&log, &tail).await;
            let job = Job::Agent {
                prompt: prompt.with_output(&output, &fixes),
                engine: spec.engine.clone(),
                may_ask: false,
            };
            let round = round as u32;
            let since = SystemTime::now();
            let fixed = self.run(&mut fixer, &format!("-f{round}"), Some(title), job).await;
            let fixed = match fixed.because(Problem::FixFailed { round }) {
                Ok((Outcome::Done(summary), _)) => Ok(clip(&summary, MAX_FIX_SUMMARY_BYTES)),
                Ok(_) => Err(anyhow!(Problem::FixEmpty { round })),
                Err(error) => Err(error),
            };
            let (outcome, error) = match &fixed {
                Ok(_) => (Ending::Done, None),
                Err(_) if self.cancel.is_cancelled() => (Ending::Stopped, None),
                Err(error) => (Ending::after(&describe(error)), Some(describe(error))),
            };
            let result = fixed.as_ref().cloned().unwrap_or_default();
            self.reporter.tell(vec![fixer.ended(outcome, error, result)]).await;
            let reason = fixed?;
            if !self.backend.touched(&self.task.path, since).await {
                bail!(Problem::FixChangedNothing { round, reason, tail });
            }
            fixes.push(reason);
        }
    }

    async fn output(&self, log: &Segment, tail: &str) -> String {
        let start = log.lines.saturating_sub(TAIL_LINES.into());
        let lines = self.backend.read_log(&log.path, start, TAIL_LINES).await.unwrap_or_default();
        let text = lines.join("\n");
        if text.trim_end().ends_with(tail.trim()) { text } else { format!("{text}\n{tail}") }
    }
}

fn command_summary(fixes: &[String], tail: &str) -> String {
    if fixes.is_empty() {
        return tail.to_owned();
    }
    let list: String =
        fixes.iter().enumerate().map(|(i, f)| format!("\n{}. {f}\n", i + 1)).collect();
    format!(
        "Passed on attempt {}, after these fixes by an agent:\n{list}\nEnd of the output:\n{}",
        fixes.len() + 1,
        clip_start(tail, MAX_FIX_SUMMARY_BYTES)
    )
}

struct Reporter {
    key: Key,
    attempt: u32,
    tx: mpsc::Sender<Msg>,
}

impl Reporter {
    async fn send(&self, batch: Batch) {
        let (key, attempt) = (self.key.clone(), self.attempt);
        let _ = self.tx.send(Msg::Progress { key, attempt, batch }).await;
    }

    async fn tell(&self, reports: Vec<Report>) {
        self.send(Batch { reports, ..Batch::default() }).await;
    }

    async fn relay(&self, scribe: &mut Scribe, mut events: mpsc::Receiver<RunEvent>) -> u64 {
        let mut batch = Batch::default();
        let (mut started_now, mut said_now, mut lines) = (0, 0, 0);
        let mut spent = None;
        let mut flush_at: Option<Instant> = None;
        loop {
            let event = tokio::select! {
                event = events.recv(), if said_now < MAX_SAID_PER_BATCH => event,
                _ = sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    batch.reports.extend(spent.take().into_iter().flat_map(|e| scribe.hear(e)));
                    self.send(std::mem::take(&mut batch)).await;
                    (started_now, said_now, flush_at) = (0, 0, None);
                    continue;
                }
            };
            let Some(event) = event else { break };
            flush_at.get_or_insert_with(|| Instant::now() + RELAY_EVERY);
            match &event {
                RunEvent::StepStarted { .. } if started_now >= MAX_STEPS_PER_BATCH => {
                    batch.omitted = true;
                    continue;
                }
                RunEvent::StepStarted { .. } => started_now += 1,
                RunEvent::Text(text) => said_now += 1024 + text.len(),
                RunEvent::Spent(_) => {
                    spent = Some(event);
                    continue;
                }
                RunEvent::LogLines(n) => {
                    lines = *n;
                    batch.log_lines = Some(lines);
                }
                _ => {}
            }
            batch.reports.extend(scribe.hear(event));
        }
        if flush_at.is_some() {
            batch.reports.extend(spent.into_iter().flat_map(|event| scribe.hear(event)));
            self.send(batch).await;
        }
        lines
    }
}
