use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    future::Future,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, anyhow, bail};
use stardust_core::{
    Action, Backend as Tool, Capacity, Delivery, DeliveryKind, Event, EventKind, Failure, Job,
    JobId, JobSpec, JobStatus, Node, NodeId, NodeKind, NodeStatus, Notice, PermissionDecision,
    PermissionMode, Problem, Project, ProjectId, SecurityDefault, SessionId, SpecError, Spent,
    Subject, ToolCall, ToolEnd, Usage, UsageRead, is_deceptive,
    protocol::{
        AgentCommands, BackendInfo, Command, MAX_LINE_BYTES, MAX_LOG_LINES, ModelInfo, Reply,
        ServerMessage, System,
    },
    ready_nodes,
    run::{self, Ask, Change, Content, Id, Need, Outline, Refused, Report, RunId, Write},
};
use stardust_review::Author;
use stardust_runtime::{
    github::PullRequest,
    problem::{Because, explain, failure},
    tool_kind,
};
use stardust_system::files;
use stardust_texts::t;
use tokio::{
    sync::mpsc,
    task::{spawn_blocking, spawn_local},
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backend::{Backend, Target},
    config::Config,
    delivery,
    execute::{Batch, Finish, Task, Work, execute, limited},
    external::ExternalMsg,
    prompt,
    server::{Outbox, Responder, encode},
    store::{Record, Resumed, Saved, Segment, Store},
    text::{clip, map_text, visible_line},
};
use stardust_core::watch::Heard;

pub use clones::CloneMsg;
use externals::Externals;
pub use sessions::SessionMsg;
use sessions::Sessions;
use subagents::Watcher;
pub use tasks::TaskMsg;
use tasks::Tasks;
use watched::Watched;
pub use worktrees::WorktreeMsg;
use worktrees::Worktrees;

mod clones;
mod externals;
mod orders;
mod projects;
mod queue;
mod sessions;
mod subagents;
mod tasks;
mod watched;
mod worktrees;

const MAX_COMMAND_LISTS: usize = 32;
const NOTIFY_DELAY: Duration = Duration::from_millis(100);
const SOFT_SAVE_DELAY: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_secs(5);
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
const WARMUP_MS: u64 = 20_000;
const READ_LIMIT: Duration = Duration::from_secs(30);
const MODELS_LIMIT: Duration = Duration::from_secs(60);
const GITHUB_LIMIT: Duration = Duration::from_secs(180);
const BACKENDS_CACHE: Duration = Duration::from_secs(2);
const MODELS_CACHE: Duration = Duration::from_secs(60 * 60);

const MAX_SPEC_BYTES: usize = 256 * 1024;
const MAX_PROMPT_BYTES: usize = 32 * 1024;
const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_DIRECTIVES: usize = 12;
const MAX_JOB_DIRECTIVES: usize = 64;
const MAX_ACTIVE_JOBS: usize = 100;
const MAX_LOADED_COMPLETED: usize = 100;
const MAX_SUMMARY_BYTES: usize = 16 * 1024;
const MAX_TOOL_EVENTS: u32 = 500;
const MAX_QUESTIONS: usize = 10;
const MAX_QUESTION_BYTES: usize = 1000;
const MAX_SHORT_WARNINGS: usize = 5;
const MAX_ISSUE_BYTES: usize = 24 * 1024;
pub const RECENT_EVENTS: usize = 200;
const MAX_RAW_BYTES: usize = MAX_LINE_BYTES / 7;
const MAX_LOG_LINE_BYTES: usize = 8 * 1024;
const MAX_STATE_BYTES: usize = MAX_LINE_BYTES * 3 / 4;

pub type Key = (JobId, NodeId);

pub enum Msg {
    Request {
        respond: Responder,
        command: Command,
    },
    Checked {
        respond: Responder,
        spec: JobSpec,
        result: Result<PathBuf>,
    },
    Pinned {
        job: JobId,
        result: Result<String>,
    },
    Progress {
        key: Key,
        attempt: u32,
        batch: Batch,
    },
    PermissionRequest {
        key: Key,
        attempt: u32,
        id: String,
        tool: String,
        detail: String,
        allow_session: bool,
    },
    PermissionSettled {
        key: Key,
        attempt: u32,
        id: String,
    },
    Finished {
        key: Key,
        attempt: u32,
        result: Result<Finish>,
    },
    Delivered {
        key: Key,
        respond: Responder,
        result: Result<String>,
    },
    Backends {
        result: Result<Vec<BackendInfo>>,
    },
    Models {
        backend: Tool,
        result: Result<Vec<ModelInfo>>,
    },
    Usage {
        backend: Tool,
        result: Result<Usage>,
    },
    ProjectChecked {
        respond: Responder,
        name: String,
        result: Result<PathBuf>,
    },
    Clone(CloneMsg),
    Session(SessionMsg),
    Task(TaskMsg),
    Worktree(WorktreeMsg),
    External(ExternalMsg),
    Heard(Box<Heard>),
    Lost(Vec<bool>),
    Wiped {
        job: JobId,
        left: Vec<Failure>,
    },
}

struct Run {
    attempt: u32,
    cancel: CancellationToken,
    decisions: mpsc::Sender<(String, PermissionDecision)>,
    pending_perms: Vec<(Need, String)>,
    perm_seq: u64,
    path: PathBuf,
    tool_events: u32,
    spent: BTreeMap<Id, Spent>,
}

struct Shipment {
    target: Target,
    kind: DeliveryKind,
    base: String,
    commit: String,
    branch: String,
    title: String,
    body: String,
}

pub struct Engine<B> {
    config: Config,
    backend: Rc<B>,
    store: Store,
    tx: mpsc::Sender<Msg>,

    records: BTreeMap<JobId, Record>,
    projects: BTreeMap<ProjectId, Project>,
    clones: clones::Clones,
    sessions: Sessions,
    tasks: Tasks,
    worktrees: Worktrees,
    externals: Externals,
    watched: Watched,
    commands: Vec<AgentCommands>,
    security: SecurityDefault,
    permission_mode: PermissionMode,
    next_job: u32,
    next_event: u64,
    recent: VecDeque<Event>,
    stopping: bool,

    runs: HashMap<Key, Run>,
    delivering: HashSet<JobId>,
    pinning: HashSet<JobId>,
    discarding: HashMap<JobId, Vec<Responder>>,
    backends: Option<(Instant, Vec<BackendInfo>)>,
    backends_waiting: Vec<Responder>,
    models: HashMap<Tool, (Instant, Vec<ModelInfo>)>,
    models_waiting: HashMap<Tool, Vec<Responder>>,
    usage_waiting: HashMap<Tool, Vec<Responder>>,

    subscribers: Vec<Outbox>,
    watchers: Vec<Watcher>,
    changed: HashSet<JobId>,
    unsaved: HashSet<JobId>,
    unsaved_discards: Vec<JobId>,
    unsaved_events: Vec<Event>,
    urgent: bool,
    waiting_memory: bool,
    notify_at: Option<Instant>,
    save_at: Option<Instant>,
    tick_at: Option<Instant>,
}

impl<B: Backend> Engine<B> {
    pub fn new(
        config: Config,
        backend: Rc<B>,
        store: Store,
        saved: Saved,
        tx: mpsc::Sender<Msg>,
    ) -> Self {
        let Saved {
            records,
            sessions,
            worktrees,
            projects,
            events,
            externals,
            watched,
            commands,
            security,
            permission_mode,
            next_job,
            next_session,
            next_worktree,
            next_external,
            next_event,
            warnings,
        } = saved;
        let mut records: BTreeMap<_, _> = records.into_iter().map(|r| (r.job.id, r)).collect();

        let completed: Vec<_> = records
            .values()
            .filter(|r| r.job.status() == JobStatus::Completed && !r.discarding)
            .map(|r| r.job.id)
            .collect();
        for id in completed.iter().rev().skip(MAX_LOADED_COMPLETED) {
            records.remove(id);
        }

        let mut engine = Self {
            config,
            backend,
            store,
            tx,
            records,
            projects: projects.into_iter().map(|p| (p.id, p)).collect(),
            clones: HashMap::new(),
            sessions: Sessions::new(sessions, next_session),
            tasks: Tasks::default(),
            worktrees: Worktrees::new(worktrees, next_worktree),
            externals: Externals::new(externals, next_external),
            watched: Watched::new(watched),
            commands,
            security,
            permission_mode: permission_mode.unwrap_or_default(),
            next_job,
            next_event,
            recent: events.into(),
            stopping: false,
            runs: HashMap::new(),
            delivering: HashSet::new(),
            pinning: HashSet::new(),
            discarding: HashMap::new(),
            backends: None,
            backends_waiting: vec![],
            models: HashMap::new(),
            models_waiting: HashMap::new(),
            usage_waiting: HashMap::new(),
            subscribers: vec![],
            watchers: vec![],
            changed: HashSet::new(),
            unsaved: HashSet::new(),
            unsaved_discards: vec![],
            unsaved_events: vec![],
            urgent: true,
            waiting_memory: false,
            notify_at: None,
            save_at: None,
            tick_at: None,
        };
        for warning in warnings {
            eprintln!("stardustd: {}", stardust_texts::failure(&warning));
            engine.event(Subject::System, EventKind::Fault, Notice::Failed(warning));
        }
        if let Err(e) = engine.leave_sandbox(permission_mode) {
            eprintln!("stardustd: {}", explain(&e));
        }
        let ids: Vec<_> = engine.records.keys().copied().collect();
        for id in ids {
            engine.fail_running(id);
            if engine.records[&id].discarding {
                engine.discarding.insert(id, vec![]);
                engine.wipe(id);
            } else {
                engine.clean_up(id);
            }
            engine.job_worktree(id);
        }
        engine.worktrees.keep_jobs(|job| engine.records.contains_key(&job));
        engine.tidy_all();
        engine.expire_externals();
        engine
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<Msg>, stop: CancellationToken) {
        while !self.stopping {
            self.settle();
            let wake = [self.notify_at, self.save_at, self.tick_at].into_iter().flatten().min();
            tokio::select! {
                Some(msg) = rx.recv() => self.handle(msg),
                _ = sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {
                    self.on_timer();
                }
                _ = stop.cancelled() => self.stopping = true,
            }
        }
        self.shut_down(rx).await;
    }

    async fn shut_down(mut self, mut rx: mpsc::Receiver<Msg>) {
        for run in self.runs.values() {
            run.cancel.cancel();
        }
        for clone in self.clones.values() {
            clone.cancel();
        }
        self.sessions.cancel_all();
        self.tasks.cancel_all();
        let ids: Vec<_> = self.records.keys().copied().collect();
        for id in ids {
            self.fail_running(id);
        }
        self.settle();
        let limit = Instant::now() + SHUTDOWN_LIMIT;
        while !(self.runs.is_empty()
            && self.delivering.is_empty()
            && self.discarding.is_empty()
            && self.clones.is_empty()
            && !self.sessions.busy()
            && !self.tasks.busy()
            && !self.worktrees.busy())
        {
            match timeout_at(limit, rx.recv()).await {
                Ok(Some(msg)) => self.handle(msg),
                _ => {
                    let secs = SHUTDOWN_LIMIT.as_secs();
                    eprintln!("stardustd: {}", t!(daemon.unfinished, secs = secs));
                    break;
                }
            }
            self.settle();
        }
        self.save();
        self.notify();
    }

    fn settle(&mut self) {
        if std::mem::take(&mut self.urgent) {
            self.schedule();
            self.urgent = false;
            self.save();
        }
        let beat = self.waiting_memory || self.watched.open() || !self.subscribers.is_empty();
        self.tick_at = beat.then(|| self.tick_at.unwrap_or_else(|| Instant::now() + TICK));
    }

    fn on_timer(&mut self) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.tick_at) {
            self.tick_at = None;
            self.subscribers.retain(Outbox::is_open);
            if self.subscribers.is_empty() {
                self.deny_all_open_permissions();
            }
            self.follow_deliveries();
            self.look_at_watched();
            self.urgent |= self.waiting_memory;
            self.notify_at.get_or_insert(now);
        }
        if due(self.save_at) {
            self.save();
        }
        if due(self.notify_at) {
            self.notify();
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Request { respond, command } => self.request(respond, command),
            Msg::Checked { respond, mut spec, result } => {
                let created = result.map_err(failure).and_then(|repo| {
                    spec.repo = repo;
                    let tools = tools_of(spec.workflow.nodes.iter().map(|node| &node.kind));
                    spec.permission_mode =
                        self.starting_mode(spec.permission_mode, &spec.repo, &tools);
                    self.create(spec).map_err(failure)
                });
                respond.send(created.map(|job| Reply::Created { run: job.into() }));
            }
            Msg::Pinned { job, result } => self.pinned(job, result),
            Msg::Progress { key, attempt, batch } => self.progress(&key, attempt, batch),
            Msg::PermissionRequest { key, attempt, id, tool, detail, allow_session } => {
                self.workflow_permission_request(key, attempt, id, tool, detail, allow_session);
            }
            Msg::PermissionSettled { key, attempt, id } => {
                self.workflow_permission_settled(key, attempt, id);
            }
            Msg::Finished { key, attempt, result } => self.finished(key, attempt, result),
            Msg::Delivered { key, respond, result } => self.delivered(key, respond, result),
            Msg::Backends { result } => {
                let result = result.map_err(failure);
                for respond in self.backends_waiting.drain(..) {
                    respond.send(result.clone().map(|backends| Reply::Backends { backends }));
                }
                self.backends = result.ok().map(|b| (Instant::now(), b));
            }
            Msg::Models { backend, result } => {
                let result = result.map_err(failure);
                for respond in self.models_waiting.remove(&backend).unwrap_or_default() {
                    respond.send(result.clone().map(|models| Reply::Models { models }));
                }
                if let Ok(models) = result {
                    self.models.insert(backend, (Instant::now(), models));
                }
            }
            Msg::Usage { backend, result } => {
                let read = result.map(|usage| UsageRead { at: now_ms(), usage }).map_err(failure);
                for respond in self.usage_waiting.remove(&backend).unwrap_or_default() {
                    respond.send(read.clone().map(|read| Reply::Usage { read }));
                }
            }
            Msg::ProjectChecked { respond, name, result } => {
                self.project_checked(respond, name, result);
            }
            Msg::Clone(msg) => self.clone_msg(msg),
            Msg::Session(msg) => self.session_msg(msg),
            Msg::Task(msg) => self.task_msg(msg),
            Msg::Worktree(msg) => self.worktree_msg(msg),
            Msg::External(msg) => self.external_msg(msg),
            Msg::Heard(heard) => self.hear_watched(*heard),
            Msg::Lost(alive) => self.watched_read(&alive),
            Msg::Wiped { job, left } => self.discarded(job, left),
        }
    }

    fn request(&mut self, respond: Responder, command: Command) {
        if self.stopping {
            return respond.send(Err(Problem::ShuttingDown.into()));
        }
        let done = match command {
            Command::Subscribe => {
                let state = self.state();
                if let Some(outbox) = respond.outbox()
                    && !self.subscribers.iter().any(|s| s.same(outbox))
                {
                    self.subscribers.push(outbox.clone());
                    self.follow_deliveries();
                }
                return respond.send(Ok(state));
            }
            Command::Create { spec } => return self.check(respond, spec),
            Command::Order { run, order } => return self.order(respond, run, order),
            Command::Delete { run } => return self.delete(respond, run),
            Command::ReadLog { run, step, start, count } => match self.phase(run, &step) {
                Ok(key) => return self.read_log(respond, key, start, count),
                Err(e) => Err(e),
            },
            Command::ReadDiff { run, step } => match self.phase(run, &step) {
                Ok(key) => return self.read_diff(respond, key),
                Err(e) => Err(e),
            },
            Command::Backends => return self.list_backends(respond),
            Command::Models { backend } => return self.list_models(respond, backend),
            Command::Usage { backend } => return self.read_usage(respond, backend),
            Command::ReadIssue { repo, number } => return self.read_issue(respond, repo, number),
            Command::CreateProject { name, repo } => {
                return self.create_project(respond, name, repo);
            }
            Command::CloneProject { name, source, dest } => {
                return self.clone_project(respond, name, &source, dest);
            }
            Command::Branches { place } => return self.read_branches(respond, place),
            Command::Open { place, base, new_worktree, engine, text, files, mode } => {
                let start = (place, base, new_worktree);
                return self.open_session(respond, start, engine, mode, (text, files));
            }
            Command::ReadWorktreeDiff { worktree } => return self.worktree_diff(respond, worktree),
            Command::Deliver { worktree, commit, kind } => {
                return self.deliver_worktree(respond, worktree, &commit, kind);
            }
            Command::RetireWorktree { worktree } => {
                return self.retire_worktree(respond, worktree, false);
            }
            Command::DiscardWorktree { worktree } => {
                return self.retire_worktree(respond, worktree, true);
            }
            Command::Archive { run, archived } => self.archive(run, archived),
            Command::Secure { run, attempts } => self.secure(run, attempts),
            Command::Rename { run, title } => self.rename(run, &title),
            Command::SetEngine { run, step, engine } => self.choose_engine(run, &step, engine),
            Command::Instruct { run, step, text } => self.instruct(run, &step, text),
            Command::Queue { run, change } => self.queue(run, change),
            Command::Follow { run, step } => return self.follow(respond, run, step),
            Command::Leave { run, step } => {
                if let Some(outbox) = respond.outbox() {
                    self.leave(outbox, run, &step);
                }
                Ok(())
            }
            Command::CancelClone { dest } => self.cancel_clone(&dest),
            Command::UpdateProject { project, name, defaults } => {
                self.update_project(project, &name, defaults)
            }
            Command::SetSecurityDefault { security } => self.set_security_default(security),
            Command::SetPermissionDefault { mode } => self.set_permission_default(mode),
            Command::SetMode { run, mode } => self.set_mode(run, mode),
            Command::RemoveProject { project } => self.remove_project(project),
            Command::StartTask { session, kind, command } => {
                self.start_task(session, kind, command)
            }
            Command::StopTask { session, kind } => self.stop_task(session, kind),
            Command::SkipSetup { session } => self.skip_setup(session),
            Command::ReadOutput { session, kind, run, start } => {
                return respond.send(Ok(self.read_output(session, kind, run, start)));
            }
            Command::ForgetWatched { only_texts, backend } => {
                self.forget_watched(only_texts, backend);
                Ok(())
            }
            Command::Shutdown => {
                self.stopping = true;
                Ok(())
            }
        };
        respond.send(done.map(|()| Reply::Done).map_err(failure));
    }

    fn check(&self, respond: Responder, spec: JobSpec) {
        let tools = tools_of(spec.workflow.nodes.iter().map(|node| &node.kind));
        let chosen = self.starting_mode(spec.permission_mode, &spec.repo, &tools);
        let mode = self.permission_mode_of(chosen, &spec.repo);
        let mode_ok = (|| -> Result<()> {
            self.admits(spec.permission_mode)?;
            for tool in tools {
                self.check_mode(tool, mode)?;
            }
            check_limits(&spec)
        })();
        if let Err(e) = mode_ok {
            return respond.send(Err(failure(e)));
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let target = Target { repo: spec.repo.clone(), base: spec.base_branch.clone() };
            let result = guard(limited(READ_LIMIT, Action::OpenRepository, async move {
                let repo = files::real(&target.repo).because(Problem::CannotOpenRepository)?;
                backend.head(&Target { repo: repo.clone(), ..target }).await?;
                Ok(repo)
            }));
            let result = result.await;
            let _ = tx.send(Msg::Checked { respond, spec, result }).await;
        });
    }

    fn list_backends(&mut self, respond: Responder) {
        if let Some((at, backends)) = &self.backends
            && at.elapsed() < BACKENDS_CACHE
        {
            return respond.send(Ok(Reply::Backends { backends: backends.clone() }));
        }
        self.backends_waiting.push(respond);
        if self.backends_waiting.len() > 1 {
            return;
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { Ok(backend.backends().await) };
            let result = guard(limited(READ_LIMIT, Action::CheckTools, work)).await;
            let _ = tx.send(Msg::Backends { result }).await;
        });
    }

    fn list_models(&mut self, respond: Responder, tool: Tool) {
        if let Some((at, models)) = self.models.get(&tool)
            && at.elapsed() < MODELS_CACHE
        {
            return respond.send(Ok(Reply::Models { models: models.clone() }));
        }
        let waiting = self.models_waiting.entry(tool).or_default();
        waiting.push(respond);
        if waiting.len() > 1 {
            return;
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { backend.models(tool).await };
            let result = guard(limited(MODELS_LIMIT, Action::ReadModels, work)).await;
            let _ = tx.send(Msg::Models { backend: tool, result }).await;
        });
    }

    fn read_usage(&mut self, respond: Responder, tool: Tool) {
        let waiting = self.usage_waiting.entry(tool).or_default();
        waiting.push(respond);
        if waiting.len() > 1 {
            return;
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { backend.usage(tool).await };
            let result = guard(limited(MODELS_LIMIT, Action::ReadUsage, work)).await;
            let _ = tx.send(Msg::Usage { backend: tool, result }).await;
        });
    }

    fn read_issue(&self, respond: Responder, repo: PathBuf, number: u64) {
        let backend = self.backend.clone();
        spawn_local(async move {
            let work = async {
                if !repo.is_absolute() {
                    bail!(Problem::Spec(SpecError::RelativeRepo));
                }
                let repo = files::real(&repo).because(Problem::CannotOpenRepository)?;
                backend.read_issue(&repo, number).await
            };
            let issue = limited(READ_LIMIT, Action::ReadIssue, work).await;
            respond.send(
                issue
                    .map(|i| Reply::Issue {
                        title: clip(&i.title, 300),
                        body: clip(&i.body, MAX_ISSUE_BYTES),
                        url: clip(&i.url, 500),
                    })
                    .map_err(failure),
            );
        });
    }

    fn create(&mut self, spec: JobSpec) -> Result<JobId> {
        let active = |r: &&Record| r.job.status() != JobStatus::Completed;
        if self.records.values().filter(active).count() >= MAX_ACTIVE_JOBS {
            bail!(Problem::TooManyJobs);
        }
        while self.worktrees(JobId(self.next_job)).exists() {
            self.next_job += 1;
        }
        let id = JobId(self.next_job);
        let job = Job::new(id, spec, now_ms())?;
        self.next_job += 1;
        let name = job.spec.name.clone();
        let record = Record {
            job,
            base: None,
            node_bases: BTreeMap::new(),
            logs: BTreeMap::new(),
            asked: BTreeMap::new(),
            discarding: false,
            delivered: None,
            resumed: BTreeMap::new(),
        };
        self.records.insert(id, record);
        self.event(id, EventKind::Spawn, Notice::JobCreated { name });
        self.secure_new(id)?;
        self.touch(id);
        Ok(id)
    }

    fn approve(&mut self, respond: Responder, id: JobId, node: NodeId, seen: &str) {
        match self.try_approve(id, &node, seen) {
            Err(e) => respond.send(Err(failure(e))),
            Ok(None) => respond.send(Ok(Reply::Done)),
            Ok(Some(shipment)) => {
                self.delivering.insert(id);
                let (backend, tx) = (self.backend.clone(), self.tx.clone());
                let limit = self.config.git_limit;
                spawn_local(async move {
                    let result = guard(async move { ship(&*backend, shipment, limit).await }).await;
                    let _ = tx.send(Msg::Delivered { key: (id, node), respond, result }).await;
                });
            }
        }
    }

    fn try_approve(&mut self, id: JobId, node: &NodeId, seen: &str) -> Result<Option<Shipment>> {
        self.ensure_free(id)?;
        let record = self.record(id)?;
        let wf = &mut record.job;
        let gate = wf.node(node)?;
        if gate.status != NodeStatus::Checkpoint {
            bail!(Problem::NotWaiting { node: node.clone() });
        }
        if gate.commit.as_deref() != Some(seen) {
            bail!(Problem::ContentChanged { node: node.clone() });
        }
        if wf.delivers_on_approve(node) {
            let (title, body) = match wf.spec.delivery {
                DeliveryKind::Merge => {
                    (format!("Merge {id}: {}", visible_line(&wf.spec.name)), String::new())
                }
                DeliveryKind::PullRequest => (delivery::title(wf), delivery::body(wf, node)),
            };
            return Ok(Some(Shipment {
                target: target(wf),
                kind: wf.spec.delivery,
                base: record.base.clone().because(Problem::NoStartCommit)?,
                commit: seen.to_owned(),
                branch: delivery::branch(id, &wf.spec.name),
                title,
                body,
            }));
        }
        wf.approve(node, now_ms())?;
        self.event((id, node), EventKind::Gate, Notice::Approved);
        self.touch(id);
        Ok(None)
    }

    fn delivered(&mut self, (id, node): Key, respond: Responder, result: Result<String>) {
        self.delivering.remove(&id);
        let result = result.and_then(|what| {
            let wf = &mut self.record(id)?.job;
            wf.approve(&node, now_ms())?;
            let commit = wf.node(&node)?.commit.clone().because(Problem::NoStartCommit)?;
            let what = clip(&visible_line(&what), 500);
            let notice = match wf.spec.delivery {
                DeliveryKind::Merge => {
                    Notice::Merged { base: wf.spec.base_branch.clone(), commit: what.clone() }
                }
                DeliveryKind::PullRequest => Notice::PullRequest { url: what.clone() },
            };
            let delivery = Delivery::new(wf.spec.delivery, commit, what, None, now_ms());
            self.job_delivered(id, delivery);
            Ok(notice)
        });
        match result {
            Ok(notice) => {
                self.event((id, &node), EventKind::Merged, notice);
                self.touch(id);
                self.clean_up(id);
                respond.send(Ok(Reply::Done));
            }
            Err(e) => {
                let error = clipped(&failure(e).under(Problem::NotDelivered));
                self.event((id, &node), EventKind::Fault, Notice::Failed(error.clone()));
                self.touch(id);
                respond.send(Err(error));
            }
        }
    }

    fn reject(&mut self, id: JobId, node: NodeId, reason: String) -> Result<()> {
        check_text(&reason)?;
        self.ensure_free(id)?;
        self.record(id)?.job.reject(&node, reason.clone(), now_ms())?;
        self.event((id, &node), EventKind::Gate, Notice::Rejected { reason });
        self.touch(id);
        Ok(())
    }

    fn retry(&mut self, id: JobId, node: NodeId) -> Result<()> {
        self.requeue(id, &node)?;
        self.event((id, &node), EventKind::Retry, Notice::Requeued);
        Ok(())
    }

    fn answer(&mut self, id: JobId, node: NodeId, text: String) -> Result<()> {
        check_text(&text)?;
        let n = self.record(id)?.job.node(&node)?;
        if n.status != NodeStatus::Failed || n.questions.is_empty() {
            bail!(Problem::NoQuestions { node });
        }
        let questions = n.questions.clone();
        self.requeue(id, &node)?;
        let record = self.record(id)?;
        let asked = record.asked.entry(node.clone()).or_default();
        asked.push(questions);
        keep_last(asked, MAX_DIRECTIVES);
        let directives = &mut record.job.node_mut(&node)?.directives;
        directives.push(format!("Respuesta a tus preguntas: {text}"));
        keep_last(directives, MAX_DIRECTIVES);
        self.event((id, &node), EventKind::Directive, Notice::Answered { text });
        Ok(())
    }

    fn requeue(&mut self, id: JobId, node: &NodeId) -> Result<()> {
        self.ensure_free(id)?;
        let record = self.record(id)?;
        let rejections: Vec<_> = record
            .job
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Failed)
            .filter_map(|n| match &n.error.as_ref()?.0[..] {
                [Problem::Rejected { reason }, ..] => Some((n.spec.id.clone(), reason.clone())),
                _ => None,
            })
            .collect();
        let resumed = resumed(record, node);
        let affected = record.job.retry(node)?;
        let target = record.job.node_mut(node)?;
        if matches!(target.spec.kind, NodeKind::Agent { .. }) {
            for (_, reason) in rejections.into_iter().filter(|(gate, _)| affected.contains(gate)) {
                target.directives.push(format!("The previous review was rejected: {reason}"));
            }
            keep_last(&mut target.directives, MAX_DIRECTIVES);
        }
        for n in &affected {
            record.node_bases.remove(n);
            record.logs.remove(n);
            record.resumed.remove(n);
        }
        record.resumed.extend(resumed.map(|kept| (node.clone(), kept)));
        let untouched = |n: &stardust_core::Node| {
            matches!(n.status, NodeStatus::Queued | NodeStatus::Failed) && n.commit.is_none()
        };
        if record.job.nodes.iter().all(untouched) {
            record.base = None;
        }
        self.touch(id);
        Ok(())
    }

    fn cancel(&mut self, id: JobId) -> Result<()> {
        self.ensure_free(id)?;
        let wf = &mut self.record(id)?.job;
        let ready: Vec<_> =
            wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
        for node in &ready {
            wf.start(node, now_ms())?;
        }
        if !self.stop_nodes(id)? {
            bail!(Problem::NothingRunning { job: id });
        }
        Ok(())
    }

    fn stop_nodes(&mut self, id: JobId) -> Result<bool> {
        let wf = &self.record(id)?.job;
        let running: Vec<_> = wf
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Running)
            .map(|n| (n.spec.id.clone(), n.attempt))
            .collect();
        for (node, attempt) in &running {
            self.record(id)?.job.fail(node, *attempt, Problem::Stopped.into(), now_ms())?;
            self.event((id, node), EventKind::Cancelled, Notice::Stopped);
            self.tools_ended(id, node);
            if let Some(run) = self.runs.get(&(id, node.clone())) {
                run.cancel.cancel();
            }
        }
        self.touch(id);
        Ok(!running.is_empty())
    }

    fn discard(&mut self, respond: Responder, id: JobId) {
        if let Some(waiting) = self.discarding.get_mut(&id) {
            return waiting.push(respond);
        }
        if let Err(e) = self.ensure_free(id).and_then(|()| self.stop_nodes(id)) {
            return respond.send(Err(failure(e)));
        }
        self.records.get_mut(&id).expect("stop_nodes lo ha encontrado").discarding = true;
        self.discarding.insert(id, vec![respond]);
        if !self.has_runs(id) {
            self.wipe(id);
        }
    }

    fn has_runs(&self, id: JobId) -> bool {
        self.runs.keys().any(|(wf, _)| *wf == id)
    }

    fn wipe(&self, id: JobId) {
        let wf = &self.records[&id].job;
        let started = wf.nodes.iter().filter(|n| n.attempt > 0).map(|n| &n.spec.id).collect();
        let owned = self.owned(wf, started);
        let (root, logs) = (self.worktrees(id), self.logs());
        let (backend, target) = (self.backend.clone(), target(wf));
        let (tx, limit) = (self.tx.clone(), self.config.git_limit);
        spawn_local(async move {
            let work = async move {
                let mut left = remove_branches(&*backend, &target, &owned, limit).await;
                let files = move || remove_files(&root, &logs, &format!("wf{}-", id.0));
                left.extend(spawn_blocking(files).await?);
                Ok(left)
            };
            let left = guard(work).await.unwrap_or_else(|e| vec![failure(e)]);
            let _ = tx.send(Msg::Wiped { job: id, left }).await;
        });
    }

    fn discarded(&mut self, id: JobId, left: Vec<Failure>) {
        let Some(record) = self.records.remove(&id) else { return };
        self.changed.remove(&id);
        self.unsaved.remove(&id);
        self.unsaved_discards.push(id);
        let name = clip(&visible_line(&record.job.spec.name), 100);
        if left.is_empty() {
            self.event(Subject::System, EventKind::System, Notice::JobDiscarded { job: id, name });
        } else {
            let notice = Notice::JobLeftovers { job: id, left };
            eprintln!("stardustd: {}", stardust_texts::notice(&notice));
            self.event(Subject::System, EventKind::Fault, notice);
        }
        self.forget_job_worktree(id);
        self.broadcast(|| ServerMessage::RunRemoved { run: id.into() });
        for respond in self.discarding.remove(&id).unwrap_or_default() {
            respond.send(Ok(Reply::Done));
        }
        self.urgent = true;
    }

    fn directive(&mut self, id: JobId, node: NodeId, text: String) -> Result<()> {
        check_text(&text)?;
        let wf = &mut self.record(id)?.job;
        if wf.nodes.iter().map(|n| n.directives.len()).sum::<usize>() >= MAX_JOB_DIRECTIVES {
            bail!(Problem::TooManyDirectives);
        }
        let target = wf.node_mut(&node)?;
        if !matches!(target.spec.kind, NodeKind::Agent { .. }) {
            bail!(Problem::NotAnAgent { node });
        }
        if target.directives.len() >= MAX_DIRECTIVES {
            bail!(Problem::NodeDirectives { node, max: MAX_DIRECTIVES as u32 });
        }
        target.directives.push(text.clone());
        self.event((id, &node), EventKind::Directive, Notice::Directive { text });
        self.touch(id);
        Ok(())
    }

    fn read_log(&mut self, respond: Responder, (id, node): Key, start: u64, count: u32) {
        let found = self.record(id).and_then(|r| {
            let n = r.job.node(&node)?;
            let segments = r.logs.get(&node).cloned();
            Ok((n.attempt, n.log_lines, segments))
        });
        let (attempt, total, segments) = match found {
            Ok(found) => found,
            Err(e) => return respond.send(Err(failure(e))),
        };
        let segments = segments.unwrap_or_else(|| {
            let path = self.logs().join(format!("{}.log", run_name(id, &node, attempt)));
            vec![Segment { title: None, path, lines: total }]
        });
        let backend = self.backend.clone();
        spawn_local(async move {
            let lines = read_segments(&*backend, segments, start, count.min(MAX_LOG_LINES)).await;
            respond.send(
                lines
                    .map(|lines| Reply::Log { start, total, lines: fit_lines(lines) })
                    .map_err(failure),
            );
        });
    }

    fn read_diff(&mut self, respond: Responder, (id, node): Key) {
        let range = self.record(id).and_then(|r| {
            let n = r.job.node(&node)?;
            let asks = n.status == NodeStatus::Checkpoint;
            let base = if n.spec.kind == NodeKind::Gate || asks {
                r.base.clone()
            } else {
                r.node_bases.get(&node).cloned()
            };
            let (base, commit) = base.zip(n.commit.clone()).because(Problem::NoResult)?;
            Ok((target(&r.job), base, commit))
        });
        let (target, base, commit) = match range {
            Ok(range) => range,
            Err(e) => return respond.send(Err(failure(e))),
        };
        self.send_diff(respond, target, base, commit);
    }

    fn send_diff(&self, respond: Responder, target: Target, base: String, commit: String) {
        let backend = self.backend.clone();
        spawn_local(async move {
            let diff = backend.diff(&target, &base, &commit, MAX_RAW_BYTES);
            let diff = limited(READ_LIMIT, Action::ReadDiff, diff).await;
            respond.send(
                diff.map(|(text, cut)| {
                    let end = text.floor_char_boundary(MAX_RAW_BYTES);
                    Reply::Diff {
                        commit,
                        text: text[..end].to_owned(),
                        truncated: cut || end < text.len(),
                    }
                })
                .map_err(failure),
            );
        });
    }

    fn schedule(&mut self) {
        self.waiting_memory = false;
        if self.stopping {
            return;
        }
        while let Some(key) = self.nothing_to_do() {
            self.skip(key);
        }
        let mut active = self.running_agents().count();
        let dying =
            self.runs.iter().filter(|(key, run)| !self.is_current(key, run.attempt)).count();
        let max_running = self.config.max_running.saturating_sub(dying);
        let per_node_mb = self.config.per_node_mb;
        let capacity = Capacity {
            max_running,
            available_mb: self.free_mb(),
            reserve_mb: self.config.reserve_mb,
            per_node_mb,
        };
        let candidates = self.records.values().filter(|r| !r.discarding).map(|r| &r.job);
        for key in ready_nodes(candidates, capacity) {
            let path = self.node_worktree(&self.records[&key.0].job, &key.1);
            if self.runs.contains_key(&key) || self.runs.values().any(|run| run.path == path) {
                continue;
            }
            if self.records[&key.0].base.is_none() {
                self.pin(key.0);
                continue;
            }
            active += usize::from(self.launch(key, path));
        }
        let waiting = |r: &Record| {
            let wf = &r.job;
            wf.nodes.iter().any(|n| n.spec.kind != NodeKind::Gate && wf.is_ready(&n.spec.id))
        };
        self.waiting_memory =
            active < max_running && self.records.values().filter(|r| !r.discarding).any(waiting);
    }

    fn nothing_to_do(&self) -> Option<Key> {
        let records = self.records.values().filter(|r| !r.discarding && r.base.is_some());
        records.map(|r| &r.job).find_map(|job| {
            let idle = job.nodes.iter().find(|n| job.has_nothing_to_do(&n.spec.id))?;
            Some((job.id, idle.spec.id.clone()))
        })
    }

    fn skip(&mut self, (id, node): Key) {
        let Ok(record) = self.record(id) else { return };
        if let Ok(Some(commit)) = record.job.skip(&node, now_ms()) {
            record.node_bases.insert(node.clone(), commit);
        }
        record.logs.insert(node.clone(), vec![]);
        self.event((id, &node), EventKind::Handoff, Notice::Skipped);
        self.touch(id);
    }

    fn running_agents(&self) -> impl Iterator<Item = &Node> {
        let nodes = self.records.values().flat_map(|r| &r.job.nodes);
        nodes.filter(|n| n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate)
    }

    fn free_mb(&self) -> u64 {
        let now = now_ms();
        let recent = |n: &&Node| n.started_at.is_some_and(|at| at + WARMUP_MS > now);
        let warming =
            self.running_agents().filter(recent).count() as u64 + self.sessions.warming(now);
        let memory = self.backend.memory();
        if memory.total_mb == 0 {
            return u64::MAX;
        }
        memory.available_mb.saturating_sub(warming * self.config.per_node_mb)
    }

    fn is_current(&self, (id, node): &Key, attempt: u32) -> bool {
        self.records
            .get(id)
            .and_then(|r| r.job.node(node).ok())
            .is_some_and(|n| n.attempt == attempt && n.status == NodeStatus::Running)
    }

    fn pin(&mut self, id: JobId) {
        if !self.pinning.insert(id) {
            return;
        }
        let target = target(&self.records[&id].job);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let head = async move { backend.head(&target).await };
            let result = guard(limited(READ_LIMIT, Action::ReadBaseBranch, head)).await;
            let _ = tx.send(Msg::Pinned { job: id, result }).await;
        });
    }

    fn pinned(&mut self, id: JobId, result: Result<String>) {
        self.pinning.remove(&id);
        let Some(record) = self.records.get_mut(&id).filter(|r| !r.discarding) else { return };
        let wf = &mut record.job;
        match result {
            Ok(head) => record.base = Some(head),
            Err(e) => {
                let error = clipped(&failure(e));
                let ready: Vec<_> =
                    wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
                for node in ready {
                    let now = now_ms();
                    if let Ok(attempt) = wf.start(&node, now) {
                        let _ = wf.fail(&node, attempt, error.clone(), now);
                    }
                }
                self.event(id, EventKind::Fault, Notice::Failed(error));
            }
        }
        self.touch(id);
    }

    fn set_mode(&mut self, run: RunId, mode: Option<PermissionMode>) -> Result<()> {
        match run {
            RunId::Session(id) => self.set_session_mode(id, mode),
            RunId::Workflow(id) => {
                self.ensure_free(id)?;
                if self.has_runs(id) {
                    bail!(Problem::StillWorking);
                }
                let (repo, backends) = {
                    let wf = &self.record(id)?.job;
                    (wf.spec.repo.clone(), tools_of(wf.nodes.iter().map(|node| &node.spec.kind)))
                };
                self.admits(mode)?;
                let resolved = self.permission_mode_of(mode, &repo);
                for backend in backends {
                    self.check_mode(backend, resolved)?;
                }
                self.record(id)?.job.spec.permission_mode = mode;
                self.touch(id);
                Ok(())
            }
            RunId::External(_) => bail!(Problem::CannotDo { run }),
        }
    }

    fn workflow_permission_request(
        &mut self,
        key: Key,
        attempt: u32,
        id: String,
        tool: String,
        detail: String,
        allow_session: bool,
    ) {
        let Some(run) = self.runs.get_mut(&key).filter(|r| r.attempt == attempt) else { return };
        self.subscribers.retain(Outbox::is_open);
        if self.subscribers.is_empty() {
            let _ = run.decisions.try_send((id, PermissionDecision::Deny));
            return;
        }
        run.perm_seq += 1;
        let need_id: Id =
            format!("perm-{}", run.perm_seq).try_into().expect("permission need id is ascii");
        let need = Need {
            id: need_id,
            at: now_ms(),
            ask: Ask::Permission {
                tool: clip(&visible_line(&tool), 100),
                detail: clip(&crate::text::reveal(&detail), 2000),
                allow_session,
            },
            settled: false,
        };
        run.pending_perms.push((need, id));
        self.changed.insert(key.0);
        self.notify_at.get_or_insert_with(Instant::now);
    }

    fn workflow_permission_settled(&mut self, key: Key, attempt: u32, id: String) {
        let Some(run) = self.runs.get_mut(&key).filter(|r| r.attempt == attempt) else { return };
        let before = run.pending_perms.len();
        run.pending_perms.retain(|(_, perm_id)| perm_id != &id);
        if run.pending_perms.len() != before {
            self.changed.insert(key.0);
            self.notify_at.get_or_insert_with(Instant::now);
        }
    }

    pub(super) fn decide_workflow(
        &mut self,
        id: JobId,
        node: NodeId,
        need: &Id,
        decision: PermissionDecision,
    ) -> Result<()> {
        let key = (id, node);
        let run = self.runs.get_mut(&key).because(Problem::Refused(Refused::NotWaiting))?;
        let pos = run
            .pending_perms
            .iter()
            .position(|(n, _)| &n.id == need)
            .because(Problem::Refused(Refused::NotWaiting))?;
        let (_, perm_id) = run.pending_perms.remove(pos);
        let _ = run.decisions.try_send((perm_id, decision));
        self.changed.insert(id);
        self.notify_at.get_or_insert_with(Instant::now);
        Ok(())
    }

    fn deny_all_open_permissions(&mut self) {
        self.deny_all_session_permissions();
        let mut touched = vec![];
        for ((job_id, _), run) in &mut self.runs {
            if !run.pending_perms.is_empty() {
                for (_, perm_id) in run.pending_perms.drain(..) {
                    let _ = run.decisions.try_send((perm_id, PermissionDecision::Deny));
                }
                touched.push(*job_id);
            }
        }
        for id in touched {
            self.changed.insert(id);
            self.notify_at.get_or_insert_with(Instant::now);
        }
    }

    fn launch(&mut self, key: Key, path: PathBuf) -> bool {
        let (id, node) = &key;
        let (logs, own_path) = (self.logs(), self.worktrees(*id).join(node.as_str()));
        let (wf_mode_override, wf_repo) = {
            let record = &self.records[id];
            (record.job.spec.permission_mode, record.job.spec.repo.clone())
        };
        let mode = self.permission_mode_of(wf_mode_override, &wf_repo);
        let record = self.records.get_mut(id).expect("ready_nodes solo da jobs existentes");
        let wf = &mut record.job;
        let Ok(attempt) = wf.start(node, now_ms()) else { return false };
        record.logs.insert(node.clone(), vec![]);
        let n = wf.node(node).expect("acaba de iniciarse");
        let asked = record.asked.get(node).map_or(&[][..], Vec::as_slice);
        let (work, what) = match &n.spec.kind {
            NodeKind::Agent { prompt, engine, may_ask } => (
                Work::Agent {
                    prompt: prompt::build(wf, n, prompt, asked),
                    engine: engine.clone(),
                    may_ask: *may_ask,
                    read_only: n.spec.is_read_only(),
                },
                Notice::Started { engine: Some(engine.clone()), attempt },
            ),
            NodeKind::Command { run, fix } => (
                Work::Command {
                    run: run.clone(),
                    fix: fix.clone().map(|fix| (fix, prompt::fix(wf, n, run))),
                },
                Notice::Started { engine: None, attempt },
            ),
            NodeKind::Security { fix, check } => (
                Work::Security {
                    by: Author::before(wf, node),
                    fix: fix.clone(),
                    prompt: prompt::secure(wf, n),
                    check: check.clone().map(|run| {
                        let prompt = prompt::fix(wf, n, &run);
                        (run, prompt)
                    }),
                },
                Notice::Started { engine: None, attempt },
            ),
            NodeKind::Gate => (Work::Gate, Notice::PreparingReview { attempt }),
        };
        let is_gate = matches!(work, Work::Gate);
        let base = record.base.clone().expect("la base se fija antes de lanzar");
        let mut parents: Vec<_> = wf.upstream(node).filter_map(|n| n.commit.clone()).collect();
        if parents.is_empty() {
            parents.push(base.clone());
        }
        let resumed = record.resumed.get(node).cloned();
        if let Some(kept) = &resumed {
            parents = vec![kept.commit.clone()];
        }
        let task = Task {
            target: target(wf),
            branch: branch(*id, node),
            reuse: wf.folder_of(node) != node,
            stale: (own_path != path && own_path.exists()).then_some(own_path),
            parents,
            base,
            resumed,
            name: n.spec.name.clone(),
            message: format!("{id} {node}: {}", visible_line(&n.spec.name)),
            work,
            mode,
            run_name: run_name(*id, node, attempt),
            logs,
            limits: self.config.limits,
            git_limit: self.config.git_limit,
            path: path.clone(),
        };
        self.event((*id, node), EventKind::Started, what);
        self.touch(*id);

        let cancel = CancellationToken::new();
        let (decisions_tx, decisions_rx) = mpsc::channel(8);
        let run = Run {
            attempt,
            cancel: cancel.clone(),
            decisions: decisions_tx,
            pending_perms: vec![],
            perm_seq: 0,
            path,
            tool_events: 0,
            spent: BTreeMap::new(),
        };
        self.runs.insert(key.clone(), run);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work =
                execute(backend, task, attempt, key.clone(), tx.clone(), decisions_rx, cancel);
            let result = guard(work).await;
            let _ = tx.send(Msg::Finished { key, attempt, result }).await;
        });
        !is_gate
    }

    fn progress(&mut self, key: &Key, attempt: u32, batch: Batch) {
        let Some(record) = self.records.get_mut(&key.0) else { return };
        let Some(run) = self.runs.get_mut(key) else { return };
        let Ok(node) = record.job.running_mut(&key.1, attempt) else { return };
        let segments = record.logs.entry(key.1.clone()).or_default();
        segments.extend(batch.segment);
        if let Some((lines, last)) = batch.log_lines.zip(segments.last_mut()) {
            last.lines = lines;
        }
        node.log_lines = segments.iter().map(|s| s.lines + u64::from(s.title.is_some())).sum();
        let (mut notices, mut writes) = (vec![], vec![]);
        for report in batch.reports {
            if let Some(call) = tell(node, &mut run.spent, &mut writes, report) {
                notices.push(Notice::Tool { tool: call.tool, detail: call.detail });
            }
        }
        if batch.omitted {
            notices.push(Notice::ToolsSkipped);
        }
        self.send_writes(key.0.into(), &(&key.1).into(), attempt, writes);
        for notice in notices {
            let Some(run) = self.runs.get_mut(key) else { break };
            run.tool_events += 1;
            let notice = match run.tool_events.cmp(&MAX_TOOL_EVENTS) {
                Ordering::Less => notice,
                Ordering::Equal => Notice::ToolsHidden,
                Ordering::Greater => break,
            };
            self.event((key.0, &key.1), EventKind::Tool, notice);
        }
        self.touch_softly(key.0);
    }

    fn finished(&mut self, key: Key, attempt: u32, result: Result<Finish>) {
        self.runs.remove(&key);
        self.urgent = true;
        if self.discarding.contains_key(&key.0) && !self.has_runs(key.0) {
            self.wipe(key.0);
        }
        if !self.is_current(&key, attempt) {
            return;
        }
        let (id, node) = key;
        let now = now_ms();
        let Ok(record) = self.record(id) else { return };
        let wf = &mut record.job;
        let result = match result {
            Ok(Finish::Asks(questions)) => {
                let questions: Vec<_> = questions
                    .iter()
                    .filter(|q| !q.trim().is_empty())
                    .take(MAX_QUESTIONS)
                    .map(|q| clip(q, MAX_QUESTION_BYTES))
                    .collect();
                if questions.is_empty() {
                    Err(anyhow!(Problem::NoQuestionsAsked))
                } else {
                    let question = clip(&questions[0], 300);
                    let notice = Notice::Asks { question, more: questions.len() as u32 - 1 };
                    let _ = wf.ask(&node, attempt, questions, now);
                    Ok((EventKind::Gate, notice))
                }
            }
            Ok(Finish::Done { base, commit, diff, summary, verdict }) => {
                if let Some(mut verdict) = verdict {
                    verdict.trouble = verdict.trouble.as_ref().map(clipped);
                    let _ = wf.review(&node, attempt, verdict);
                }
                let summary = clip(&summary, MAX_SUMMARY_BYTES);
                let _ = wf.finish(&node, attempt, commit, diff, summary, now);
                let review = wf.node(&node).is_ok_and(|n| n.status == NodeStatus::Checkpoint);
                record.node_bases.insert(node.clone(), base);
                Ok(if review {
                    (EventKind::Gate, Notice::AwaitingApproval)
                } else {
                    (EventKind::Handoff, Notice::Finished)
                })
            }
            Err(e) => Err(e),
        };
        let (kind, notice) = result.unwrap_or_else(|e| {
            let error = clipped(&failure(e));
            if let Ok(record) = self.record(id) {
                let _ = record.job.fail(&node, attempt, error.clone(), now);
            }
            (EventKind::Fault, Notice::Failed(error))
        });
        self.event((id, &node), kind, notice);
        self.tools_ended(id, &node);
        self.touch(id);
    }

    fn fail_running(&mut self, id: JobId) {
        let Ok(record) = self.record(id) else { return };
        let lost = record.job.recover(now_ms());
        for node in &lost {
            self.event((id, node), EventKind::Fault, Notice::Failed(Problem::Interrupted.into()));
            self.tools_ended(id, node);
        }
        if !lost.is_empty() {
            self.touch(id);
        }
    }

    fn clean_up(&self, id: JobId) {
        let wf = &self.records[&id].job;
        let root = self.worktrees(id);
        if wf.status() != JobStatus::Completed || !root.exists() {
            return;
        }
        let gates: Vec<_> =
            wf.nodes.iter().filter(|n| wf.delivers_on_approve(&n.spec.id)).collect();
        let shipped = gates
            .iter()
            .flat_map(|g| prompt::ancestors(wf, &g.spec.id))
            .chain(gates.iter().copied())
            .map(|n| &n.spec.id)
            .collect();
        let owned = self.owned(wf, shipped);
        let (backend, target) = (self.backend.clone(), target(wf));
        let limit = self.config.git_limit;
        spawn_local(async move {
            for (path, branch) in owned {
                let work = backend.remove(&target, &path, &branch);
                if let Err(e) = limited(limit, Action::RemoveWorktree, work).await {
                    eprintln!("stardustd: {}: {}", path.display(), explain(&e));
                }
            }
            let _ = fs::remove_dir(root);
        });
    }

    fn owned(&self, wf: &Job, mut nodes: Vec<&NodeId>) -> Vec<(PathBuf, String)> {
        nodes.sort_unstable();
        nodes.dedup();
        nodes.sort_by_key(|n| wf.folder_of(n) != *n);
        let root = self.worktrees(wf.id);
        nodes.into_iter().map(|n| (root.join(n.as_str()), branch(wf.id, n))).collect()
    }

    fn record(&mut self, id: JobId) -> Result<&mut Record> {
        self.records.get_mut(&id).ok_or_else(|| anyhow!(Problem::UnknownJob { job: id }))
    }

    fn ensure_free(&self, id: JobId) -> Result<()> {
        if self.discarding.contains_key(&id) {
            bail!(Problem::Discarding { job: id });
        }
        if self.delivering.contains(&id) {
            bail!(Problem::DeliveryRunning { job: id });
        }
        Ok(())
    }

    fn worktrees(&self, id: JobId) -> PathBuf {
        self.config.data_dir.join("worktrees").join(format!("wf-{}", id.0))
    }

    fn node_worktree(&self, wf: &Job, node: &NodeId) -> PathBuf {
        self.worktrees(wf.id).join(wf.folder_of(node).as_str())
    }

    fn logs(&self) -> PathBuf {
        self.config.data_dir.join("logs")
    }

    fn touch(&mut self, id: JobId) {
        self.touch_softly(id);
        self.job_worktree(id);
        self.urgent = true;
    }

    fn touch_softly(&mut self, id: JobId) {
        self.changed.insert(id);
        self.unsaved.insert(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn event(&mut self, about: impl Into<Subject>, kind: EventKind, notice: Notice) {
        let event = Event {
            seq: self.next_event,
            at: now_ms(),
            about: about.into(),
            kind,
            notice: map_text(&notice, &|s| clip(&visible_line(&clip(s, 500)), 1000)),
        };
        self.next_event += 1;
        self.broadcast(|| ServerMessage::Event { event: event.clone() });
        if self.recent.len() >= RECENT_EVENTS {
            self.recent.pop_front();
        }
        self.recent.push_back(event.clone());
        self.unsaved_events.push(event);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn broadcast(&mut self, message: impl FnOnce() -> ServerMessage) {
        if !self.subscribers.is_empty() {
            let line: Arc<str> = encode(&message());
            self.subscribers.retain(|s| s.send_line(&line));
            if self.subscribers.is_empty() {
                self.deny_all_open_permissions();
            }
        }
    }

    fn fit_job(&self, wf: &Job) -> (Outline, usize) {
        let mode = self.permission_mode_of(wf.spec.permission_mode, &wf.spec.repo);
        let (mut outline, _) = fit(wf);
        let own = wf.spec.permission_mode.is_some();
        let _ = outline.run.apply(Report::Mode { mode, own });
        for ((job_id, node_id), run) in &self.runs {
            if *job_id == wf.id && !run.pending_perms.is_empty() {
                let step = Id::from(node_id);
                for (need, _) in &run.pending_perms {
                    let _ = outline.run.apply(Report::Need {
                        step: step.clone(),
                        attempt: run.attempt,
                        need: need.clone(),
                    });
                }
            }
        }
        let len = json_len(&outline);
        (outline, len)
    }

    fn notify(&mut self) {
        self.notify_at = None;
        let mut changed: Vec<_> = self.changed.drain().collect();
        self.tell_externals();
        self.tell_watched();
        if self.subscribers.is_empty() {
            return;
        }
        changed.sort_unstable();
        for id in changed {
            let outline = self.fit_job(&self.records[&id].job).0;
            self.broadcast(|| ServerMessage::Run(outline));
        }
        let system = self.system();
        self.broadcast(|| ServerMessage::System { system });
    }

    fn save(&mut self) {
        self.save_at = None;
        self.save_sessions();
        self.save_externals();
        self.save_watched();
        if self.unsaved.is_empty() && self.unsaved_events.is_empty() {
            return;
        }
        let records = self.unsaved.iter().filter_map(|id| self.records.get(id));
        let discards = &self.unsaved_discards;
        match self.store.save(records, discards, &self.unsaved_events) {
            Ok(()) => {
                self.unsaved.clear();
                self.unsaved_discards.clear();
                self.unsaved_events.clear();
            }
            Err(e) => {
                eprintln!("stardustd: {}", t!(daemon.unsaved, error = explain(&e)));
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }

    fn save_sessions(&mut self) {
        let (sessions, worktrees) = (&mut self.sessions, &mut self.worktrees);
        if sessions.unsaved.is_empty()
            && sessions.unsaved_subagents().next().is_none()
            && sessions.removed.is_empty()
            && worktrees.unsaved.is_empty()
            && worktrees.removed.is_empty()
        {
            return;
        }
        let records = sessions.unsaved.iter().filter_map(|id| sessions.record(*id));
        let places = worktrees.unsaved.iter().filter_map(|id| worktrees.get(*id));
        let subagents = sessions.unsaved_subagents();
        let gone = (&sessions.removed[..], &worktrees.removed[..]);
        match self.store.save_sessions((records, subagents, places), gone) {
            Ok(()) => {
                sessions.subagents_saved();
                sessions.unsaved.clear();
                sessions.removed.clear();
                worktrees.unsaved.clear();
                worktrees.removed.clear();
            }
            Err(e) => {
                eprintln!("stardustd: {}", t!(daemon.unsaved_sessions, error = explain(&e)));
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }

    fn system(&self) -> System {
        let memory = self.backend.memory();
        let running_nodes = self
            .records
            .values()
            .flat_map(|r| &r.job.nodes)
            .filter(|n| n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate)
            .count();
        System {
            running_nodes: running_nodes as u32,
            max_running: self.config.max_running as u32,
            available_mb: memory.available_mb,
            total_mb: memory.total_mb,
        }
    }

    fn state(&self) -> Reply {
        let events: Vec<_> = self.recent.iter().cloned().collect();
        let mut order: Vec<_> = self.records.values().map(|r| &r.job).collect();
        order.sort_by_key(|w| (w.status() == JobStatus::Completed, Reverse(w.id)));
        let sessions = self.sessions.list();
        let worktrees = self.worktrees.list();
        let projects: Vec<_> = self.projects.values().cloned().collect();
        let commands = self.commands.clone();
        let tasks = self.tasks.list();
        let fixed = json_len(&events)
            + json_len(&sessions)
            + json_len(&worktrees)
            + json_len(&projects)
            + json_len(&commands)
            + json_len(&tasks);
        let mut left = MAX_STATE_BYTES.saturating_sub(fixed);
        let mut jobs = vec![];
        for (sent, wf) in order.iter().enumerate() {
            let (mut wf, mut len) = self.fit_job(wf);
            if len > left / (order.len() - sent) {
                wf.trim();
                len = json_len(&wf);
            }
            if len > left {
                break;
            }
            left -= len;
            jobs.push(wf);
        }
        jobs.sort_by_key(|outline: &Outline| outline.run.id());
        let mut runs: Vec<_> = sessions.into_iter().map(Outline::from).chain(jobs).collect();
        for external in self.externals.list() {
            let len = json_len(&external);
            if len <= left {
                left -= len;
                runs.push(external);
            }
        }
        let mut watched = vec![];
        for group in self.watched.list() {
            let len = json_len(group);
            if len <= left {
                left -= len;
                watched.push(group.clone());
            }
        }
        let system = self.system();
        let security = self.security;
        let permission_mode = self.permission_mode;
        Reply::State {
            events,
            system,
            runs,
            projects,
            worktrees,
            commands,
            tasks,
            security,
            permission_mode,
            watched,
        }
    }
}

async fn remove_branches<B: Backend>(
    backend: &B,
    target: &Target,
    owned: &[(PathBuf, String)],
    limit: Duration,
) -> Vec<Failure> {
    let started = Instant::now();
    let (mut kept, mut cause) = (vec![], None);
    for (path, branch) in owned {
        let rest = limit.saturating_sub(started.elapsed());
        let work = backend.remove(target, path, branch);
        if let Err(e) = limited(rest, Action::RemoveWorktree, work).await {
            kept.push(branch.as_str());
            cause.get_or_insert(e);
        }
    }
    let left = Problem::BranchesLeft { branches: kept.join(", "), path: (&target.repo).into() };
    cause.map(|e| failure(e).under(left)).into_iter().collect()
}

fn remove_files(root: &Path, logs: &Path, prefix: &str) -> Vec<Failure> {
    let mut left = vec![];
    let mut check = |path: &Path, result: io::Result<()>| match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            left.push(failure(e.into()).under(Problem::CannotDelete { path: path.into() }));
        }
        _ => {}
    };
    check(root, fs::remove_dir_all(root));
    match fs::read_dir(logs) {
        Ok(entries) => {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(prefix) {
                    check(&entry.path(), fs::remove_file(entry.path()));
                }
            }
        }
        Err(e) => check(logs, Err(e)),
    }
    left
}

async fn ship<B: Backend>(backend: &B, s: Shipment, git_limit: Duration) -> Result<String> {
    match s.kind {
        DeliveryKind::Merge => {
            let merge = backend.merge(&s.target, &s.base, &s.commit, &s.title);
            limited(git_limit, Action::Merge, merge).await
        }
        DeliveryKind::PullRequest => {
            let request = PullRequest {
                commit: &s.commit,
                branch: &s.branch,
                base: &s.target.base,
                expected_base: &s.base,
                title: &s.title,
                body: &s.body,
            };
            let open = backend.open_pull_request(&s.target, request);
            limited(GITHUB_LIMIT, Action::OpenPullRequest, open).await
        }
    }
}

async fn read_segments<B: Backend>(
    backend: &B,
    segments: Vec<Segment>,
    start: u64,
    count: u32,
) -> Result<Vec<String>> {
    let (mut skip, count) = (start, count as usize);
    let mut lines = vec![];
    for s in segments {
        if let Some(title) = s.title {
            if skip == 0 && lines.len() < count {
                lines.push(format!("── {title} ──"));
            }
            skip = skip.saturating_sub(1);
        }
        if skip >= s.lines {
            skip -= s.lines;
            continue;
        }
        let want = (count - lines.len()).min((s.lines - skip) as usize);
        if want == 0 {
            break;
        }
        let found = backend.read_log(&s.path, skip, want as u32).await?;
        let short = found.len() < want;
        lines.extend(found);
        skip = 0;
        if short {
            break;
        }
    }
    Ok(lines)
}

fn run_name(id: JobId, node: &NodeId, attempt: u32) -> String {
    format!("wf{}-{node}-{attempt}", id.0)
}

fn keep_last<T>(items: &mut Vec<T>, max: usize) {
    items.drain(..items.len().saturating_sub(max));
}

async fn guard<T: 'static>(work: impl Future<Output = Result<T>> + 'static) -> Result<T> {
    spawn_local(work)
        .await
        .unwrap_or_else(|e| Err(anyhow!(Problem::Internal { detail: e.to_string() })))
}

fn target(wf: &Job) -> Target {
    Target { repo: wf.spec.repo.clone(), base: wf.spec.base_branch.clone() }
}

fn tell(
    node: &mut Node,
    spent: &mut BTreeMap<Id, Spent>,
    writes: &mut Vec<Write>,
    report: Report,
) -> Option<ToolCall> {
    if let Report::Write { step, write: Write::Entry { change, .. }, .. } = &report
        && let Change::Add { content: Content::Person { text, .. } } = change
    {
        writes.extend(node.ask(step.as_str(), text));
        return None;
    }
    let mut begin = |id: String, call: ToolCall| {
        writes.push(node.begin(id, call.clone()));
        Some(call)
    };
    match report {
        Report::Step { step } => {
            let detail = step.engine.map_or("", |engine| engine.backend.label());
            let call = ToolCall {
                tool: step.name,
                detail: detail.into(),
                started_at: Some(now_ms()),
                ..ToolCall::default()
            };
            begin(step.id.into(), call)
        }
        Report::Ended { step, at, outcome, .. } => {
            let end = ToolEnd::after(Some(at), outcome);
            writes.extend(node.end(step.as_str(), end));
            None
        }
        Report::Progress { step, model, tokens, cost_usd, .. } => {
            if step.as_str() == node.spec.id.as_str() || node.spec.kind.is_security() {
                node.model = model.or(node.model.take());
            }
            if (tokens, cost_usd) != (None, None) {
                let now = Spent { tokens, cost_usd };
                node.spend(step.as_str(), now);
                spent.insert(step, now);
                node.spent = Spent::default();
                spent.values().for_each(|more| node.spent += *more);
            }
            None
        }
        Report::Write { step, write: Write::Entry { id, change, .. }, .. } => {
            let id = format!("{step}:{id}");
            match change {
                Change::Add { content: Content::Tool(call) } => begin(id, call),
                Change::ToolEnded { end } => {
                    writes.extend(node.end(&id, end));
                    None
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn resumed(record: &Record, node: &NodeId) -> Option<Resumed> {
    let now = record.job.node(node).ok()?;
    let rejected = |error: &Failure| error.has(|p| matches!(p, Problem::Rejected { .. }));
    if now.error.as_ref().is_some_and(rejected) {
        return None;
    }
    let Some(verdict) = &now.verdict else { return record.resumed.get(node).cloned() };
    verdict.trouble.as_ref()?;
    let (base, commit) = record.node_bases.get(node).cloned().zip(now.commit.clone())?;
    let summary = now.summary.clone();
    (base != commit).then_some(Resumed { base, commit, summary })
}

fn branch(id: JobId, node: &NodeId) -> String {
    format!("stardust/wf-{}/{node}", id.0)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn clipped(error: &Failure) -> Failure {
    map_text(error, &|s| clip(s, MAX_TEXT_BYTES))
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        bail!(Problem::TextLength { max: MAX_TEXT_BYTES as u32 });
    }
    Ok(())
}

fn tools_of<'a>(kinds: impl Iterator<Item = &'a NodeKind>) -> Vec<Tool> {
    let tool = |kind: &NodeKind| match kind {
        NodeKind::Agent { engine, .. } => Some(engine.backend),
        NodeKind::Command { fix, .. } => fix.as_ref().map(|fix| fix.engine.backend),
        NodeKind::Security { fix, .. } => Some(fix.engine.backend),
        _ => None,
    };
    kinds.filter_map(tool).collect()
}

fn check_limits(spec: &JobSpec) -> Result<()> {
    spec.validate()?;
    for node in &spec.workflow.nodes {
        let text = match &node.kind {
            NodeKind::Agent { prompt, .. } => prompt,
            NodeKind::Command { run, .. } | NodeKind::Security { check: Some(run), .. } => {
                if run.chars().any(is_deceptive) {
                    bail!(Problem::HiddenCharacters { node: node.id.clone() });
                }
                run
            }
            NodeKind::Security { check: None, .. } | NodeKind::Gate => continue,
        };
        if text.len() > MAX_PROMPT_BYTES {
            bail!(Problem::LongText { node: node.id.clone(), max: MAX_PROMPT_BYTES as u32 });
        }
    }
    if json_len(spec) > MAX_SPEC_BYTES {
        bail!(Problem::LongJob { max: MAX_SPEC_BYTES as u32 });
    }
    Ok(())
}

fn json_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

fn fit(wf: &Job) -> (Outline, usize) {
    let sent = Outline::from(wf);
    let len = json_len(&sent);
    if len <= MAX_STATE_BYTES / 2 {
        return (sent, len);
    }
    let mut copy = wf.clone();
    for n in &mut copy.nodes {
        n.summary = clip(&n.summary, 500);
        n.questions.iter_mut().for_each(|q| *q = clip(q, 200));
        if let Some(verdict) = &mut n.verdict {
            let left = verdict.findings.len().saturating_sub(MAX_SHORT_WARNINGS);
            verdict.findings.truncate(MAX_SHORT_WARNINGS);
            verdict.more = verdict.more.saturating_add(left as u32);
        }
        n.error = n.error.as_ref().map(|e| map_text(e, &|s| clip(s, 500)));
    }
    let mut sent = Outline::from(&copy);
    sent.trim();
    let len = json_len(&sent);
    (sent, len)
}

fn fit_lines(lines: Vec<String>) -> Vec<String> {
    let mut left = MAX_RAW_BYTES;
    lines
        .into_iter()
        .map(|l| clip(&l, MAX_LOG_LINE_BYTES))
        .take_while(|l| {
            let fits = l.len() <= left;
            left = left.saturating_sub(l.len());
            fits
        })
        .collect()
}
