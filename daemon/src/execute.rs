use std::{
    future::Future,
    path::PathBuf,
    rc::Rc,
    time::{Duration, SystemTime},
};

use anyhow::{Result, anyhow, bail};
use stardust_core::{
    Action, DiffStat, FixLoop, PermissionDecision, PermissionMode, Problem, Verdict,
    run::{Outcome as Ending, Report},
};
use stardust_review::Author;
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
    security::{Judged, verdict},
    store::{Resumed, Segment},
    text::{clip, clip_start},
};

const RELAY_EVERY: Duration = Duration::from_millis(200);
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const MAX_STEPS_PER_BATCH: usize = 20;
const MAX_SAID_PER_BATCH: usize = 256 * 1024;
const MAX_FIX_SUMMARY_BYTES: usize = 2 * 1024;
const TAIL_LINES: u32 = 200;
pub const REVIEWER: &str = "stardome";

pub struct Task {
    pub target: Target,
    pub path: PathBuf,
    pub branch: String,
    pub reuse: bool,
    pub stale: Option<PathBuf>,
    pub parents: Vec<String>,
    pub base: String,
    pub resumed: Option<Resumed>,
    pub name: String,
    pub message: String,
    pub work: Work,
    pub mode: PermissionMode,
    pub run_name: String,
    pub logs: PathBuf,
    pub limits: Limits,
    pub git_limit: Duration,
}

pub enum Work {
    Gate,
    Agent {
        prompt: String,
        engine: stardust_core::Engine,
        may_ask: bool,
        read_only: bool,
    },
    Command {
        run: String,
        fix: Option<(FixLoop, FixPrompt)>,
    },
    Security {
        fix: FixLoop,
        prompt: FixPrompt,
        check: Option<(String, FixPrompt)>,
        by: Option<Author>,
    },
}

pub enum Finish {
    Done { base: String, commit: String, diff: DiffStat, summary: String, verdict: Option<Verdict> },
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
    decisions: mpsc::Receiver<(String, PermissionDecision)>,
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
    let mut runner =
        Runner { backend: &*backend, task: &task, cancel: &cancel, reporter, decisions };
    let mut told = None;
    let (summary, read_only) = match &task.work {
        Work::Gate => {
            let commit = worktree.base;
            let stat = backend.diff_stat(target, base, &commit);
            let diff = git(Action::CompareCommits).run(stat).await?;
            let (base, summary) = (base.clone(), String::new());
            return Ok(Finish::Done { base, commit, diff, summary, verdict: None });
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
        Work::Security { fix, prompt, check, by } => {
            let plan = Plan { fix, prompt, check: check.as_ref() };
            let (summary, verdict) = runner.security(&mut scribe, plan, by.clone()).await?;
            told = Some(verdict);
            (summary, false)
        }
    };
    if cancel.is_cancelled() {
        bail!(Problem::Cancelled);
    }
    if read_only {
        let base = worktree.base;
        let (commit, diff) = (base.clone(), DiffStat::default());
        return Ok(Finish::Done { commit, base, diff, summary, verdict: None });
    }
    let done =
        git(Action::SaveChanges).run(backend.commit(target, &worktree, &task.message)).await?;
    let (base, diff) = match &task.resumed {
        Some(Resumed { base, .. }) => {
            let stat = backend.diff_stat(target, base, &done.commit);
            (base.clone(), git(Action::CompareCommits).run(stat).await?)
        }
        None => (worktree.base, done.diff),
    };
    Ok(Finish::Done { base, commit: done.commit, diff, summary, verdict: told })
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

struct Plan<'a> {
    fix: &'a FixLoop,
    prompt: &'a FixPrompt,
    check: Option<&'a (String, FixPrompt)>,
}

#[derive(Default)]
struct Progress {
    fixes: Vec<String>,
    fixers: Vec<Author>,
    by: Option<Author>,
    reviews: u32,
    checks: u32,
    changed: bool,
    found: Verdict,
}

struct Fixed {
    said: Result<String>,
    touched: bool,
    author: Author,
}

struct Runner<'a, B> {
    backend: &'a B,
    task: &'a Task,
    cancel: &'a CancellationToken,
    reporter: Reporter,
    decisions: mpsc::Receiver<(String, PermissionDecision)>,
}

const COMMAND_PERMISSION_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl<B: Backend> Runner<'_, B> {
    async fn ask_command_permission(&mut self, id: &str, command: &str) -> Result<()> {
        if self.task.mode != PermissionMode::Ask {
            return Ok(());
        }
        let _ = self
            .reporter
            .tx
            .send(Msg::PermissionRequest {
                key: self.reporter.key.clone(),
                attempt: self.reporter.attempt,
                id: id.to_owned(),
                tool: "Command".into(),
                detail: clip(command, 2000),
                allow_session: false,
            })
            .await;
        let decision = tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            () = sleep(COMMAND_PERMISSION_TIMEOUT) => None,
            got = async {
                while let Some((got_id, dec)) = self.decisions.recv().await {
                    if got_id == id {
                        return Some(dec);
                    }
                }
                None
            } => got,
        };
        let _ = self
            .reporter
            .tx
            .send(Msg::PermissionSettled {
                key: self.reporter.key.clone(),
                attempt: self.reporter.attempt,
                id: id.to_owned(),
            })
            .await;
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        match decision {
            Some(PermissionDecision::AllowOnce | PermissionDecision::AllowSession) => Ok(()),
            Some(PermissionDecision::Deny) => bail!(Problem::PermissionDenied),
            None => bail!(Problem::PermissionTimedOut),
        }
    }

    async fn run(
        &mut self,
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
        if let Job::Command { run } = &job {
            self.ask_command_permission(&format!("cmd-{name}"), run).await?;
        }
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
            mode: self.task.mode,
            worktree: self.task.path.clone(),
            repo: self.task.target.repo.clone(),
            log_path,
            limits: self.task.limits,
            read_only,
        };
        let (events, received) = mpsc::channel(64);
        let (dec_tx, dec_rx) = mpsc::channel(8);
        let decisions_in = &mut self.decisions;
        let forward_decisions = async {
            while let Some(item) = decisions_in.recv().await {
                if dec_tx.send(item).await.is_err() {
                    break;
                }
            }
            std::future::pending::<()>().await
        };
        let run = self.backend.run(
            request,
            events,
            self.task.mode.asks().then_some(dec_rx),
            self.cancel.clone(),
        );
        let work = async {
            let (outcome, lines) = tokio::join!(run, self.reporter.relay(scribe, received));
            (outcome, lines)
        };
        let (outcome, lines) = tokio::select! {
            res = work => res,
            () = forward_decisions => unreachable!(),
        };
        segment.lines = lines;
        Ok((outcome?, segment))
    }

    async fn command(
        &mut self,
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

            let output = self.output(&log, &tail).await;
            let ask = prompt.with_output(&output, &fixes);
            let round = round as u32;
            let Fixed { said, touched, .. } = self.fix(scribe, &spec.engine, round, ask).await;
            let reason = said?;
            if !touched {
                bail!(Problem::FixChangedNothing { round, reason, tail });
            }
            fixes.push(reason);
        }
    }

    async fn fix(
        &mut self,
        scribe: &mut Scribe,
        engine: &stardust_core::Engine,
        round: u32,
        prompt: String,
    ) -> Fixed {
        let title = t!(attempt.fix, round = round);
        let (mut fixer, started) = scribe.child(&title, engine);
        self.reporter.tell(started).await;
        let job = Job::Agent { prompt, engine: engine.clone(), may_ask: false };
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
        let author = Author::of_engine(engine, fixer.model.as_deref());
        self.reporter.tell(vec![fixer.ended(outcome, error, result)]).await;
        Fixed { said: fixed, touched: self.backend.touched(&self.task.path, since).await, author }
    }

    async fn security(
        &mut self,
        scribe: &mut Scribe,
        plan: Plan<'_>,
        by: Option<Author>,
    ) -> Result<(String, Verdict)> {
        let resumed = self.task.resumed.as_ref();
        let mut progress = Progress { by, changed: resumed.is_some(), ..Progress::default() };
        let ended = self.rounds(scribe, plan, &mut progress).await;
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        if let Err(error) = ended {
            if progress.changed {
                match self.review(scribe, &mut progress).await? {
                    Judged::Done(review) | Judged::Blocks(review, _) => {
                        progress.found = verdict(&review);
                    }
                    Judged::Trouble(_) => {}
                }
            }
            progress.found.trouble = Some(describe(&error));
        }
        let before = resumed.map(|kept| kept.summary.clone()).filter(|text| !text.is_empty());
        let now = Some(fixed_summary(&progress.fixes)).filter(|text| !text.is_empty());
        let summary: Vec<_> = before.into_iter().chain(now).collect();
        Ok((summary.join("\n"), progress.found))
    }

    async fn rounds(
        &mut self,
        scribe: &mut Scribe,
        Plan { fix: spec, prompt, check }: Plan<'_>,
        progress: &mut Progress,
    ) -> Result<()> {
        let max = usize::from(spec.max_attempts);
        loop {
            if let Some((run, prompt)) = check.filter(|_| progress.changed) {
                self.check(scribe, (spec, prompt), run, progress).await?;
            }
            let (review, blocking) = match self.review(scribe, progress).await? {
                Judged::Trouble(trouble) => {
                    progress.found = Verdict::failed(trouble);
                    return Ok(());
                }
                Judged::Done(review) => {
                    progress.found = verdict(&review);
                    return Ok(());
                }
                Judged::Blocks(review, list) => (review, list),
            };
            progress.found = verdict(&review);
            let used = progress.fixes.len();
            if used >= max {
                let count = review.findings.iter().filter(|one| one.blocks).count() as u32;
                bail!(Problem::StillBlocked { count, fixes: used as u32 });
            }
            let ask = prompt.with_findings(&blocking, &progress.fixes);
            let (reason, touched) = self.improve(scribe, spec, ask, progress).await?;
            if !touched {
                bail!(Problem::FixSettled { round: used as u32 + 1, reason });
            }
        }
    }

    async fn check(
        &mut self,
        scribe: &mut Scribe,
        (spec, prompt): (&FixLoop, &FixPrompt),
        run: &str,
        progress: &mut Progress,
    ) -> Result<()> {
        loop {
            progress.checks += 1;
            let checks = progress.checks;
            let title = t!(attempt.check, round = checks);
            let suffix = format!("-c{checks}");
            let (outcome, log) =
                self.attempt(scribe, format!("check-{checks}"), &suffix, title, run).await?;
            let (code, tail) = match outcome {
                Outcome::Done(_) => return Ok(()),
                Outcome::Failed { code, tail } => (code, tail),
                Outcome::Asks(_) => bail!(Problem::UnexpectedQuestions),
            };
            let fixes = progress.fixes.len();
            if fixes >= usize::from(spec.max_attempts) {
                bail!(Problem::CommandEnded { code: Some(code), fixes: fixes as u32, tail });
            }
            let output = self.output(&log, &tail).await;
            let ask = prompt.with_output(&output, &progress.fixes);
            let (reason, touched) = self.improve(scribe, spec, ask, progress).await?;
            if !touched {
                bail!(Problem::FixChangedNothing { round: fixes as u32 + 1, reason, tail });
            }
        }
    }

    async fn improve(
        &mut self,
        scribe: &mut Scribe,
        spec: &FixLoop,
        ask: String,
        progress: &mut Progress,
    ) -> Result<(String, bool)> {
        let round = progress.fixes.len() as u32 + 1;
        let Fixed { said, touched, author } = self.fix(scribe, &spec.engine, round, ask).await;
        if touched {
            progress.changed = true;
            progress.fixers.push(author);
            progress.by = Author::common(&progress.fixers);
        }
        let reason = said?;
        if touched {
            progress.fixes.push(reason.clone());
        }
        Ok((reason, touched))
    }

    async fn review(&self, scribe: &mut Scribe, progress: &mut Progress) -> Result<Judged> {
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        progress.reviews += 1;
        progress.changed = false;
        progress.fixers.clear();
        let (round, by) = (progress.reviews, progress.by.clone());
        let title = t!(attempt.review, round = round);
        let id = format!("review-{round}");
        let (tool, detail) = (title.clone(), REVIEWER.to_owned());
        let mut reports = scribe.hear(RunEvent::StepStarted { id: id.clone(), tool, detail });
        let path = self.task.logs.join(format!("{}-s{round}.log", self.task.run_name));
        let segment = Some(Segment { title: Some(title), path, lines: 0 });
        self.reporter.send(Batch { segment, reports, ..Batch::default() }).await;
        let Task { target, path, base, .. } = self.task;
        let answer = self.backend.review(&target.repo, path, base, by, self.cancel).await;
        if self.cancel.is_cancelled() {
            bail!(Problem::Cancelled);
        }
        let judged = Judged::from(answer);
        let failed = !matches!(judged, Judged::Done(_));
        reports = scribe.hear(RunEvent::StepEnded { id, failed });
        self.reporter.tell(reports).await;
        Ok(judged)
    }

    async fn attempt(
        &mut self,
        scribe: &mut Scribe,
        id: String,
        suffix: &str,
        title: String,
        run: &str,
    ) -> Result<(Outcome, Segment)> {
        let started =
            RunEvent::StepStarted { id: id.clone(), tool: title.clone(), detail: run.to_owned() };
        self.reporter.tell(scribe.hear(started)).await;
        let job = Job::Command { run: run.to_owned() };
        let (outcome, log) = self.run(scribe, suffix, Some(title), job).await?;
        let failed = !matches!(outcome, Outcome::Done(_));
        self.reporter.tell(scribe.hear(RunEvent::StepEnded { id, failed })).await;
        Ok((outcome, log))
    }

    async fn output(&self, log: &Segment, tail: &str) -> String {
        let start = log.lines.saturating_sub(TAIL_LINES.into());
        let lines = self.backend.read_log(&log.path, start, TAIL_LINES).await.unwrap_or_default();
        let text = lines.join("\n");
        if text.trim_end().ends_with(tail.trim()) { text } else { format!("{text}\n{tail}") }
    }
}

fn listed(fixes: &[String]) -> String {
    fixes.iter().enumerate().map(|(i, f)| format!("\n{}. {f}\n", i + 1)).collect()
}

fn fixed_summary(fixes: &[String]) -> String {
    match fixes {
        [] => String::new(),
        _ => format!("Security fixes by an agent:\n{}", listed(fixes)),
    }
}

fn command_summary(fixes: &[String], tail: &str) -> String {
    if fixes.is_empty() {
        return tail.to_owned();
    }
    let list = listed(fixes);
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
                RunEvent::PermissionRequest { id, tool, detail, allow_session } => {
                    let _ = self
                        .tx
                        .send(Msg::PermissionRequest {
                            key: self.key.clone(),
                            attempt: self.attempt,
                            id: id.clone(),
                            tool: tool.clone(),
                            detail: detail.clone(),
                            allow_session: *allow_session,
                        })
                        .await;
                    continue;
                }
                RunEvent::PermissionSettled { id } => {
                    let _ = self
                        .tx
                        .send(Msg::PermissionSettled {
                            key: self.key.clone(),
                            attempt: self.attempt,
                            id: id.clone(),
                        })
                        .await;
                    continue;
                }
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
