use std::{collections::HashSet, future::Future, path::PathBuf, rc::Rc, time::Duration};

use anyhow::{Result, anyhow, bail};
use stardust_core::{Action, DiffStat, FixLoop, Problem, Spent};
use stardust_runtime::{
    problem::Because,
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
    store::Segment,
    text::{clip, clip_start, visible_line},
};

const RELAY_EVERY: Duration = Duration::from_millis(200);
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const MAX_STEPS_PER_BATCH: usize = 20;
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
    pub steps: Vec<RunEvent>,
    pub model: Option<String>,
    pub spent: Option<Spent>,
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

    let reporter = Reporter { key, attempt, tx, spent: Spent::default(), runs: 0 };
    let mut runner = Runner { backend: &*backend, task: &task, cancel: &cancel, reporter };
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
            match runner.run("", None, job).await?.0 {
                Outcome::Done(summary) => (summary, *read_only),
                Outcome::Asks(questions) if *may_ask => return Ok(Finish::Asks(questions)),
                Outcome::Asks(_) => bail!(Problem::UnexpectedQuestions),
                Outcome::Failed { code, tail } => {
                    bail!(Problem::CommandEnded { code: Some(code), fixes: 0, tail })
                }
            }
        }
        Work::Command { run, fix } => (runner.command(run, fix.as_ref()).await?, false),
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
        &mut self,
        suffix: &str,
        title: Option<String>,
        job: Job,
    ) -> Result<(Outcome, Segment)> {
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        let name = format!("{}{suffix}", self.task.run_name);
        let log_path = self.task.logs.join(format!("{name}.log"));
        let mut segment = Segment { title, path: log_path.clone(), lines: 0 };
        self.reporter.send(Batch { segment: Some(segment.clone()), ..Batch::default() }).await;
        let request = RunRequest {
            name,
            job,
            worktree: self.task.path.clone(),
            repo: self.task.target.repo.clone(),
            log_path,
            limits: self.task.limits,
        };
        let (events, received) = mpsc::channel(64);
        let run = self.backend.run(request, events, self.cancel.clone());
        let (outcome, lines) = tokio::join!(run, self.reporter.relay(received));
        segment.lines = lines;
        Ok((outcome?, segment))
    }

    async fn command(&mut self, run: &str, fix: Option<&(FixLoop, FixPrompt)>) -> Result<String> {
        let fix = fix.filter(|(l, _)| l.max_attempts > 0);
        let max = fix.map_or(0, |(l, _)| l.max_attempts);
        let mut fixes: Vec<String> = vec![];
        loop {
            let round = fixes.len() + 1;
            let title = fix.map(|_| t!(attempt.title, name = self.task.name, round = round));
            let step = format!("intento-{round}");
            if let Some(title) = &title {
                self.reporter.start(&step, title, run).await;
            }
            let suffix = if round == 1 { String::new() } else { format!("-r{round}") };
            let job = Job::Command { run: run.to_owned() };
            let (outcome, log) = self.run(&suffix, title, job).await?;
            let (code, tail) = match outcome {
                Outcome::Done(tail) => {
                    self.reporter.end(&step, false).await;
                    return Ok(command_summary(&fixes, &tail));
                }
                Outcome::Failed { code, tail } => (code, tail),
                Outcome::Asks(_) => bail!(Problem::UnexpectedQuestions),
            };
            self.reporter.end(&step, true).await;
            let Some((spec, prompt)) = fix.filter(|_| fixes.len() < usize::from(max)) else {
                bail!(Problem::CommandEnded { code: Some(code), fixes: max.into(), tail });
            };

            let title = t!(attempt.fix, round = round);
            let step = format!("correccion-{round}");
            self.reporter.start(&step, &title, spec.engine.backend.label()).await;
            let output = self.output(&log, &tail).await;
            let job = Job::Agent {
                prompt: prompt.with_output(&output),
                engine: spec.engine.clone(),
                may_ask: false,
            };
            let (outcome, _) = self
                .run(&format!("-f{round}"), Some(title), job)
                .await
                .because(Problem::FixFailed { round: round as u32 })?;
            let Outcome::Done(summary) = outcome else {
                bail!(Problem::FixEmpty { round: round as u32 })
            };
            self.reporter.end(&step, false).await;
            fixes.push(clip(&summary, MAX_FIX_SUMMARY_BYTES));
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
        "Superada al intento {}, tras estas correcciones de un agente:\n{list}\nFinal de la \
         salida:\n{}",
        fixes.len() + 1,
        clip_start(tail, MAX_FIX_SUMMARY_BYTES)
    )
}

struct Reporter {
    key: Key,
    attempt: u32,
    tx: mpsc::Sender<Msg>,
    spent: Spent,
    runs: u32,
}

impl Reporter {
    async fn send(&self, batch: Batch) {
        let (key, attempt) = (self.key.clone(), self.attempt);
        let _ = self.tx.send(Msg::Progress { key, attempt, batch }).await;
    }

    async fn start(&self, id: &str, tool: &str, detail: &str) {
        let step = started(id.into(), tool, detail);
        self.send(Batch { steps: vec![step], ..Batch::default() }).await;
    }

    async fn end(&self, id: &str, failed: bool) {
        let step = RunEvent::StepEnded { id: id.into(), failed };
        self.send(Batch { steps: vec![step], ..Batch::default() }).await;
    }

    async fn relay(&mut self, mut events: mpsc::Receiver<RunEvent>) -> u64 {
        self.runs += 1;
        let mut batch = Batch::default();
        let mut started_now = 0;
        let mut open = HashSet::new();
        let mut flush_at: Option<Instant> = None;
        let mut total = self.spent;
        let mut lines = 0;
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                _ = sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    self.send(std::mem::take(&mut batch)).await;
                    (started_now, flush_at) = (0, None);
                    continue;
                }
            };
            let Some(event) = event else { break };
            flush_at.get_or_insert_with(|| Instant::now() + RELAY_EVERY);
            let scoped = |id: &str| format!("{}:{}", self.runs, clip(id, 100));
            match event {
                RunEvent::StepStarted { id, tool, detail } => {
                    if started_now >= MAX_STEPS_PER_BATCH {
                        batch.omitted = true;
                        continue;
                    }
                    started_now += 1;
                    if open.len() >= 1000 {
                        open.clear();
                    }
                    open.insert(scoped(&id));
                    batch.steps.push(started(scoped(&id), &tool, &detail));
                }
                RunEvent::StepEnded { id, failed } => {
                    let id = scoped(&id);
                    if open.remove(&id) {
                        batch.steps.push(RunEvent::StepEnded { id, failed });
                    }
                }
                RunEvent::Model(model) => batch.model = Some(clip(&visible_line(&model), 100)),
                RunEvent::Text(_) => {}
                RunEvent::Spent(spent) => {
                    total = self.spent;
                    total += spent;
                    batch.spent = Some(total);
                }
                RunEvent::LogLines(n) => {
                    lines = n;
                    batch.log_lines = Some(n);
                }
            }
        }
        if flush_at.is_some() {
            self.send(batch).await;
        }
        self.spent = total;
        lines
    }
}

fn started(id: String, tool: &str, detail: &str) -> RunEvent {
    let clean = |s: &str, max| clip(&visible_line(&clip(s, max)), max);
    RunEvent::StepStarted { id, tool: clean(tool, 80), detail: clean(detail, 200) }
}
