use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    fs,
    future::{Future, pending},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use anyhow::{Result, bail, ensure};
use stardust_core::{
    AttentionKind, Backend as Tool, DeliveryKind, DeliveryState, DiffStat, EdgeSpec, Engine,
    Engines, Event, EventKind, Failure, FixLoop, GithubRepo, Job, JobId, JobSpec, JobStatus,
    ModeSupport, Node, NodeKind, NodeSpec, NodeStatus, Notice, PermissionMode, Place, Problem,
    Project, ProjectDefaults, Role, SecurityDefault, SessionId, Snapshot, Spent, ToolCall, ToolEnd,
    ToolKind, Usage, Workflow, Worktree as Tree, WorktreeId, WorktreeStatus,
    protocol::{
        self, AgentCommand, AgentCommands, BackendInfo, Branch, CloneStage, Command, ModelInfo,
        Reply, Request, ServerMessage,
    },
    run::{
        self as outline, Content, Id, Order, Outcome as How, Outline, Run, RunId, Status,
        Transcript,
    },
};
use stardust_review::{Author, Review, Trouble};
use stardust_runtime::{
    git::{Checkout as Folder, Committed, Worktree},
    github::{Issue, PullRequest},
    run::{self, Outcome, RunEvent, RunRequest},
    session::{Input, SessionEvent, SessionRequest},
    task::{Output, TaskRequest},
};
use stardust_system::{
    files,
    link::waiting::{self as link, ReadHalf, WriteHalf},
    meter::Memory,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{Notify, mpsc},
    task::{JoinHandle, LocalSet, spawn_local},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backend::{Backend, Target},
    chat::SessionRecord,
    config::Config,
    engine::Msg,
    execute::{Finish, Task, Work, execute},
    prompt,
    server::read_line,
    store::{Record, Store},
};

mod externals;
mod modes;
mod queue;
mod security;
mod tasks;

const WF: JobId = JobId(1);
const GIT_LIMIT: Duration = Duration::from_secs(3);

fn said(failure: &Failure) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    stardust_texts::failure(failure)
}

fn told(event: &Event) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    stardust_texts::notice(&event.notice)
}

fn offered(names: &str) -> Vec<AgentCommand> {
    let command = |name: &str| AgentCommand { name: name.into(), description: None };
    names.split(' ').map(command).collect()
}

#[derive(Default)]
struct Fake {
    looks: Cell<u32>,
    placed: RefCell<Vec<Option<PathBuf>>>,
    commits: Cell<u32>,
    hold: RefCell<HashSet<String>>,
    stubborn: Cell<bool>,
    release: Notify,
    prompts: RefCell<Vec<(String, String)>>,
    engines: RefCell<Vec<(String, Engine)>>,
    worktrees: RefCell<Vec<(bool, String, String, String)>>,
    busy: RefCell<HashSet<PathBuf>>,
    commands_fail: Cell<u32>,
    commands_error: Cell<bool>,
    empty_fix: Cell<bool>,
    asks: Cell<u32>,
    flood: Cell<bool>,
    git_hangs: Cell<bool>,
    merges: RefCell<Vec<(String, String)>>,
    pull_requests: RefCell<Vec<[String; 5]>>,
    delivery_error: Cell<bool>,
    slow_delivery: Cell<bool>,
    removed: RefCell<Vec<String>>,
    repo_missing: Cell<bool>,
    slow_removal: Cell<bool>,
    diffs: RefCell<Vec<(String, String)>>,
    logs: RefCell<HashMap<PathBuf, Vec<String>>>,
    huge_log: Cell<bool>,
    no_memory: Cell<bool>,
    memory_mb: Cell<u64>,
    cleanups: Cell<u32>,
    backend_checks: Cell<u32>,
    model_reads: Cell<u32>,
    usage_reads: Cell<u32>,
    github_hangs: Cell<bool>,
    cloned: RefCell<Vec<String>>,
    said: RefCell<Vec<(String, String)>>,
    modes: RefCell<Vec<stardust_core::PermissionMode>>,
    decisions: RefCell<Vec<stardust_core::PermissionDecision>>,
    resumed: RefCell<Vec<(Option<String>, String)>>,
    chosen: RefCell<Vec<Option<String>>>,
    knew: RefCell<Vec<Option<Vec<AgentCommand>>>>,
    talking: Cell<u32>,
    retired: RefCell<Vec<String>>,
    pull_state: Cell<Option<DeliveryState>>,
    commit_fails: Cell<bool>,
    unchanged: Cell<bool>,
    idle_fix: Cell<bool>,
    broken_fix: RefCell<Option<(String, Problem)>>,
    review: RefCell<Option<String>>,
    read_only: RefCell<Vec<String>>,
    exposed: Cell<bool>,
    shares: Cell<bool>,
    performed: RefCell<Vec<TaskRequest>>,
    performing: Cell<u32>,
    reviews: RefCell<VecDeque<Result<Review, Trouble>>>,
    reviewed: RefCell<Vec<String>>,
    authors: RefCell<Vec<Option<String>>>,
    slow_review: Cell<bool>,
}

impl Fake {
    fn prompt(&self, run: &str) -> String {
        let prompts = self.prompts.borrow();
        prompts.iter().find(|(name, _)| name == run).expect("no se ha ejecutado").1.clone()
    }

    fn runs(&self) -> Vec<String> {
        self.prompts.borrow().iter().map(|(name, _)| name.clone()).collect()
    }

    fn open(&self, created: bool, path: &Path, branch: &str, base: String) -> Result<Worktree> {
        assert!(!self.busy.borrow().contains(path), "worktree en uso por otro nodo");
        fs::create_dir_all(path)?;
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        self.worktrees.borrow_mut().push((created, name, branch.into(), base.clone()));
        Ok(Worktree { path: path.into(), branch: branch.into(), base })
    }

    async fn deliver(&self) -> Result<()> {
        if self.slow_delivery.get() {
            self.release.notified().await;
        }
        if self.delivery_error.get() {
            bail!("el checkout tiene cambios sin guardar");
        }
        Ok(())
    }

    async fn work(
        &self,
        request: &RunRequest,
        events: &mpsc::Sender<RunEvent>,
        cancel: &CancellationToken,
    ) -> Result<Outcome> {
        let step = |id: &str, detail: &str| RunEvent::StepStarted {
            id: id.into(),
            tool: "Bash".into(),
            detail: detail.into(),
        };
        events.send(step("s1", "ls\x1b[2J")).await?;
        if let run::Job::Agent { engine, .. } = &request.job {
            let model = format!("{}-real", engine.model.as_deref().unwrap_or("uno"));
            events.send(RunEvent::Model(model)).await?;
            events.send(RunEvent::Text(format!("Voy con {}", request.name))).await?;
            let spent = Spent { tokens: Some(10), cost_usd: Some(0.5) };
            events.send(RunEvent::Spent(spent)).await?;
        }
        let lines = vec![format!("salida de {}", request.name); 3];
        self.logs.borrow_mut().insert(request.log_path.clone(), lines);
        events.send(RunEvent::LogLines(3)).await?;
        if self.flood.get() {
            for i in 0..50_000 {
                events.send(step(&i.to_string(), &"x".repeat(10_000))).await?;
            }
        }

        let (rest, last) = request.name.rsplit_once('-').unwrap();
        let fixing = last.starts_with('f');
        let rest =
            if last.starts_with(['f', 'r', 'c']) { rest.rsplit_once('-').unwrap().0 } else { rest };
        let node = rest.split_once('-').unwrap().1;
        let held = self.hold.borrow().contains(if fixing { last } else { node });
        if held {
            tokio::select! {
                _ = self.release.notified() => {}
                _ = cancel.cancelled() => {
                    if !self.stubborn.get() {
                        bail!("cancelado");
                    }
                    events.send(step("s2", "tardío")).await?;
                    self.release.notified().await;
                }
            }
        }
        if let run::Job::Agent { may_ask: true, .. } = request.job
            && self.asks.get() > 0
        {
            self.asks.set(self.asks.get() - 1);
            return Ok(Outcome::Asks(vec!["¿A o B?".into(), "¿Y C?".into()]));
        }
        if let Some((_, problem)) = self.broken_fix.borrow_mut().take_if(|(name, _)| name == last) {
            bail!(problem);
        }
        if fixing && self.empty_fix.get() {
            return Ok(Outcome::Failed { code: 1, tail: String::new() });
        }
        if let run::Job::Command { .. } = request.job {
            if self.commands_error.get() {
                bail!("tiempo máximo agotado");
            }
            if self.commands_fail.get() > 0 {
                self.commands_fail.set(self.commands_fail.get() - 1);
                return Ok(Outcome::Failed { code: 1, tail: "1 test falla".into() });
            }
        }
        if let Some(review) = self.review.borrow().clone().filter(|_| node == "review") {
            return Ok(Outcome::Done(review));
        }
        let who = if fixing { last } else { node };
        Ok(Outcome::Done(format!("resumen de {who}")))
    }
}

impl Backend for Fake {
    fn cleanup_stale(&self) -> Result<()> {
        assert!(self.busy.borrow().is_empty());
        self.cleanups.set(self.cleanups.get() + 1);
        bail!("no debe impedir el arranque")
    }

    async fn touched(&self, _: &Path, _: SystemTime) -> bool {
        !self.idle_fix.get()
    }

    async fn head(&self, target: &Target) -> Result<String> {
        if target.base == "missing" {
            bail!("no existe la rama");
        }
        Ok("base".into())
    }

    async fn prepare(
        &self,
        _: &Target,
        path: &Path,
        branch: &str,
        parents: &[String],
    ) -> Result<Worktree> {
        if self.git_hangs.get() {
            pending::<()>().await;
        }
        self.open(true, path, branch, parents.join("+"))
    }

    async fn reuse(&self, _: &Target, path: &Path, branch: &str, parent: &str) -> Result<Worktree> {
        assert!(path.exists(), "no hay worktree que reutilizar");
        self.open(false, path, branch, parent.into())
    }

    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        _decisions: Option<mpsc::Receiver<(String, stardust_core::PermissionDecision)>>,
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        self.modes.borrow_mut().push(request.mode);
        let prompt = match &request.job {
            run::Job::Agent { prompt, engine, .. } => {
                self.engines.borrow_mut().push((request.name.clone(), engine.clone()));
                prompt.clone()
            }
            run::Job::Command { run } => run.clone(),
        };
        self.prompts.borrow_mut().push((request.name.clone(), prompt));
        if request.read_only {
            self.read_only.borrow_mut().push(request.name.clone());
        }
        let free = self.busy.borrow_mut().insert(request.worktree.clone());
        assert!(free, "dos nodos a la vez en el mismo worktree");
        let result = self.work(&request, &events, &cancel).await;
        self.busy.borrow_mut().remove(&request.worktree);
        result
    }

    fn current_branch(&self, repo: &Path) -> Result<String> {
        Ok(if repo.ends_with("repo") { "main" } else { "missing" }.into())
    }

    async fn converse(
        &self,
        request: SessionRequest,
        mut inputs: mpsc::Receiver<Input>,
        events: mpsc::Sender<SessionEvent>,
        cancel: CancellationToken,
    ) -> Result<()> {
        self.talking.set(self.talking.get() + 1);
        self.modes.borrow_mut().push(request.mode);
        self.placed.borrow_mut().push(request.trees.clone());
        self.knew.borrow_mut().push(request.commands.clone());
        self.resumed.borrow_mut().push((request.resume.clone(), request.history.clone()));
        std::fs::create_dir_all(&request.state)?;
        let talk = async {
            let mut using = request.engine.clone();
            if request.resume.is_none() {
                events.send(SessionEvent::Started { id: request.name.clone() }).await?;
            }
            while let Some(input) = inputs.recv().await {
                if let Input::Engine(engine) = &input {
                    using = engine.clone();
                }
                let Input::Message(message) = input else { continue };
                let text = message.whole();
                self.chosen.borrow_mut().push(using.model.clone());
                if using.model.as_deref() == Some("malo") {
                    let kept = request.engine.clone();
                    let refused = std::mem::replace(&mut using, kept.clone());
                    events.send(SessionEvent::Refused { refused, kept }).await?;
                }
                self.said.borrow_mut().push((request.name.clone(), text.clone()));
                if let Some(names) = text.strip_prefix("ofrece ") {
                    events.send(SessionEvent::Commands(offered(names))).await?;
                }
                events.send(SessionEvent::Text("Va".into())).await?;
                let (id, tool) = ("s1".to_owned(), "Bash".to_owned());
                events.send(SessionEvent::Step { id, tool, detail: "ls".into() }).await?;
                if text.ends_with("enorme") {
                    for _ in 0..8 {
                        events.send(SessionEvent::Text("ñ línea\n".repeat(90_000))).await?;
                    }
                }
                if text.ends_with("muere") {
                    bail!("se ha caído");
                }
                if text.starts_with("pide permiso") {
                    events
                        .send(SessionEvent::PermissionRequest {
                            id: "req-1".into(),
                            tool: "Bash".into(),
                            detail: "cargo test".into(),
                            allow_session: true,
                        })
                        .await?;
                    let decision = loop {
                        match inputs.recv().await {
                            Some(Input::Decide { id, decision }) if id == "req-1" => {
                                break decision;
                            }
                            Some(_) => continue,
                            None => break stardust_core::PermissionDecision::Deny,
                        }
                    };
                    self.decisions.borrow_mut().push(decision);
                    let said = match decision {
                        stardust_core::PermissionDecision::Deny => "denegado",
                        _ => "permitido",
                    };
                    events.send(SessionEvent::Text(said.into())).await?;
                }
                if text.starts_with("delega") {
                    let (id, tool) = ("sub".to_owned(), "Agent".to_owned());
                    let detail = "revisa".into();
                    events.send(SessionEvent::Step { id, tool, detail }).await?;
                    let inside = |id: &str, event| SessionEvent::Subagent {
                        id: id.into(),
                        event: Box::new(event),
                    };
                    let step = |id: &str, tool: &str| {
                        let (id, tool) = (id.into(), tool.into());
                        SessionEvent::Step { id, tool, detail: "mira".into() }
                    };
                    for event in [
                        inside("sub", SessionEvent::Asked("revisa esto".into())),
                        inside("sub", SessionEvent::Text("\n\nVoy".into())),
                        inside("sub", step("nieta", "Agent")),
                        inside("nieta", step("s9", "Bash")),
                        inside("nieta", SessionEvent::StepEnded { id: "s9".into(), failed: false }),
                        inside("sub", SessionEvent::StepEnded { id: "nieta".into(), failed: true }),
                        inside("sub", step("s8", "Bash")),
                    ] {
                        events.send(event).await?;
                    }
                }
                let mut error = None;
                if text.ends_with("cuelga") {
                    while !matches!(inputs.recv().await, Some(Input::Interrupt) | None) {}
                    error = Some(Failure::other("interrumpido"));
                } else if text.ends_with("límite") {
                    error = Some(Problem::UsageLimit { tool: Tool::Claude }.into());
                } else {
                    if text.ends_with("espera") {
                        self.release.notified().await;
                    }
                    let id = "s1".to_owned();
                    events.send(SessionEvent::StepEnded { id, failed: false }).await?;
                    events.send(SessionEvent::Text("hecho".into())).await?;
                }
                events
                    .send(SessionEvent::TurnEnded {
                        spent: Spent { tokens: Some(7), cost_usd: Some(0.5) },
                        error,
                    })
                    .await?;
            }
            Ok(())
        };
        let result = tokio::select! {
            result = talk => result,
            () = cancel.cancelled() => Ok(()),
        };
        self.talking.set(self.talking.get() - 1);
        result
    }

    async fn checkout(&self, repo: &Path, branch: Option<&str>, free: bool) -> Result<Folder> {
        let branch = branch.unwrap_or("main");
        if branch != "main" && !free {
            bail!(Problem::Worktree(stardust_core::WorktreeError::Busy));
        }
        Ok(Folder { path: repo.into(), branch: branch.into(), head: "base".into() })
    }

    async fn look(&self, _: &Path) -> Result<Snapshot> {
        self.looks.set(self.looks.get() + 1);
        let diff = DiffStat { files: 1, added: 2, removed: 0 };
        let tip = format!("visto{}", self.looks.get());
        Ok(Snapshot { branch: "main".into(), base: "base".into(), tip, diff })
    }

    async fn perform(
        &self,
        request: TaskRequest,
        output: mpsc::Sender<Output>,
        cancel: CancellationToken,
    ) -> Result<Option<i32>> {
        self.performed.borrow_mut().push(request.clone());
        self.performing.set(self.performing.get() + 1);
        let mut told = Output::default();
        told.push(format!("$ {}", request.command));
        let _ = output.send(told).await;
        let stays = request.command.contains("sirve") || request.command.contains("tarda");
        let code = tokio::select! {
            () = cancel.cancelled() => Err(Problem::Cancelled.into()),
            () = pending(), if stays => unreachable!(),
            () = sleep(Duration::from_millis(5)), if !stays => {
                Ok(Some(i32::from(request.command.contains("falla"))))
            }
        };
        sleep(Duration::from_millis(20)).await;
        self.performing.set(self.performing.get() - 1);
        assert!(request.worktree.exists(), "la carpeta se ha borrado con algo en marcha");
        code
    }

    async fn review(
        &self,
        _: &Path,
        _: &Path,
        base: &str,
        by: Option<Author>,
        cancel: &CancellationToken,
    ) -> Result<Review, Trouble> {
        self.authors.borrow_mut().push(by.map(|by| by.words().join(" ")));
        self.reviewed.borrow_mut().push(base.into());
        if self.slow_review.get() {
            cancel.cancelled().await;
        }
        let answer = self.reviews.borrow_mut().pop_front();
        answer.unwrap_or_else(|| security::found(&[]))
    }

    async fn commit(&self, _: &Target, wt: &Worktree, _: &str) -> Result<Committed> {
        if self.commit_fails.get() {
            bail!("no cabe");
        }
        let diff = DiffStat { files: 1, added: 2, removed: 0 };
        if self.unchanged.get() {
            return Ok(Committed { commit: wt.base.clone(), diff: DiffStat::default() });
        }
        self.commits.set(self.commits.get() + 1);
        Ok(Committed { commit: format!("c{}", self.commits.get()), diff })
    }

    async fn diff_stat(&self, _: &Target, _: &str, _: &str) -> Result<DiffStat> {
        Ok(DiffStat { files: 1, added: 2, removed: 0 })
    }

    async fn diff(&self, _: &Target, a: &str, b: &str, max: usize) -> Result<(String, bool)> {
        self.diffs.borrow_mut().push((a.into(), b.into()));
        Ok(("\x01".repeat(max), true))
    }

    async fn merge(&self, _: &Target, base: &str, commit: &str, _: &str) -> Result<String> {
        self.deliver().await?;
        self.merges.borrow_mut().push((base.into(), commit.into()));
        Ok("fusionado".into())
    }

    async fn open_pull_request(&self, _: &Target, r: PullRequest<'_>) -> Result<String> {
        self.deliver().await?;
        let request = [r.commit, r.branch, r.base, r.title, r.body].map(String::from);
        self.pull_requests.borrow_mut().push(request);
        Ok("https://github.com/a/b/pull/7".into())
    }

    async fn pull_request_state(&self, _: &Target, _: &str) -> Result<DeliveryState> {
        self.pull_state.get().ok_or_else(|| anyhow::anyhow!("sin red"))
    }

    async fn person(&self, _: &Target) -> Option<String> {
        Some("Ana".into())
    }

    async fn retire(&self, _: &Target, path: &Path, branch: &str) -> Result<()> {
        fs::remove_dir_all(path)?;
        self.retired.borrow_mut().push(branch.into());
        Ok(())
    }

    async fn remove(&self, _: &Target, path: &Path, branch: &str) -> Result<()> {
        assert!(!self.busy.borrow().contains(path), "borra un worktree en uso");
        if self.slow_removal.get() {
            self.release.notified().await;
        }
        if self.repo_missing.get() {
            bail!("no se puede abrir el repositorio");
        }
        if path.exists() {
            fs::remove_dir_all(path)?;
        }
        self.removed.borrow_mut().push(branch.into());
        Ok(())
    }

    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>> {
        if self.huge_log.get() {
            return Ok(vec!["\x01".repeat(700_000); count as usize]);
        }
        let logs = self.logs.borrow();
        Ok(logs[path].iter().skip(start as usize).take(count as usize).cloned().collect())
    }

    async fn models(&self, backend: Tool) -> Result<Vec<ModelInfo>> {
        self.model_reads.set(self.model_reads.get() + 1);
        sleep(Duration::from_millis(50)).await;
        ensure!(backend == Tool::Codex, "sin sesión");
        Ok(vec![ModelInfo::new("gpt", "GPT", false)])
    }

    async fn usage(&self, backend: Tool) -> Result<Usage> {
        self.usage_reads.set(self.usage_reads.get() + 1);
        sleep(Duration::from_millis(50)).await;
        ensure!(backend == Tool::Codex, "sin sesión");
        Ok(Usage { plan: Some("Plus".into()), ..Usage::default() })
    }

    async fn branches(&self, _: &Path) -> Result<Vec<Branch>> {
        Ok(vec![Branch { name: "otra".into(), worktree: None }])
    }

    async fn backends(&self) -> Vec<BackendInfo> {
        self.backend_checks.set(self.backend_checks.get() + 1);
        sleep(Duration::from_millis(50)).await;
        vec![BackendInfo {
            backend: Tool::Codex,
            problem: Some(Failure::other("sin sesión")),
            session_problem: None,
            modes: vec![],
            shared_session: false,
        }]
    }

    async fn read_issue(&self, _: &Path, number: u64) -> Result<Issue> {
        if self.github_hangs.get() {
            pending::<()>().await;
        }
        Ok(Issue { title: format!("Issue {number}"), body: "x".repeat(100_000), url: "u".into() })
    }

    async fn clone_repo(
        &self,
        repo: &GithubRepo,
        dest: &Path,
        progress: &dyn Fn(CloneStage, u8),
        cancel: &CancellationToken,
    ) -> Result<()> {
        progress(CloneStage::Downloading, 40);
        self.cloned.borrow_mut().push(repo.url());
        if self.github_hangs.get() {
            cancel.cancelled().await;
            bail!("clonación cancelada");
        }
        fs::create_dir_all(dest)?;
        Ok(())
    }

    fn isolates(&self) -> bool {
        !self.exposed.get()
    }

    fn mode_support(&self, backend: Tool) -> Vec<ModeSupport> {
        let mode = |mode| match mode {
            PermissionMode::Sandbox if self.exposed.get() => {
                ModeSupport::unsupported(mode, Problem::NoIsolation)
            }
            PermissionMode::Sandbox if self.shares.get() && backend == Tool::Claude => {
                ModeSupport::unsupported(mode, Problem::SandboxNeedsAccount { tool: backend })
            }
            PermissionMode::Automatic if backend == Tool::Opencode => {
                ModeSupport::unsupported(mode, Problem::OpencodeNoAutomatic)
            }
            _ => ModeSupport::supported(mode),
        };
        PermissionMode::ALL.map(mode).into()
    }

    fn memory(&self) -> Memory {
        let available_mb = match self.memory_mb.get() {
            _ if self.no_memory.get() => 100,
            0 => 32_000,
            mb => mb,
        };
        Memory { available_mb, total_mb: 32_000 }
    }
}

struct Daemon {
    dir: tempfile::TempDir,
    fake: Rc<Fake>,
    stop: CancellationToken,
    task: JoinHandle<Result<()>>,
}

fn start(dir: &Path, fake: &Rc<Fake>) -> (CancellationToken, JoinHandle<Result<()>>) {
    let stop = CancellationToken::new();
    let mut config = Config::new(dir.join("run"), dir.join("data"));
    config.git_limit = GIT_LIMIT;
    (stop.clone(), spawn_local(crate::serve(config, fake.clone(), stop)))
}

impl Daemon {
    async fn new(fake: Fake) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("run")).unwrap();
        stardust_system::private_dir(&dir.path().join("run")).unwrap();
        fs::create_dir(dir.path().join("repo")).unwrap();
        let fake = Rc::new(fake);
        let (stop, task) = start(dir.path(), &fake);
        Self { dir, fake, stop, task }
    }

    fn socket(&self) -> PathBuf {
        protocol::socket_path(&self.dir.path().join("run"))
    }

    fn spec(&self) -> JobSpec {
        let agent = |may_ask| NodeKind::Agent {
            prompt: "haz algo".into(),
            engine: Engine::default(),
            may_ask,
        };
        let node = |id: &str, role, kind| NodeSpec {
            id: id.try_into().unwrap(),
            name: id.into(),
            role,
            kind,
            needs_findings: None,
        };
        let edge = |from: &str, to: &str| EdgeSpec {
            from: from.try_into().unwrap(),
            to: to.try_into().unwrap(),
            label: String::new(),
        };
        JobSpec {
            name: "Demo".into(),
            repo: self.dir.path().join("repo"),
            base_branch: "main".into(),
            task: String::new(),
            delivery: DeliveryKind::Merge,
            permission_mode: None,
            workflow: Workflow {
                name: "Prueba".into(),
                nodes: vec![
                    node("plan", Role::Planner, agent(true)),
                    node("work", Role::Backend, agent(false)),
                    node(
                        "verify",
                        Role::Verifier,
                        NodeKind::Command { run: "cargo test".into(), fix: None },
                    ),
                    node("gate", Role::Gate, NodeKind::Gate),
                ],
                edges: vec![edge("plan", "work"), edge("work", "verify"), edge("verify", "gate")],
            },
        }
    }

    fn fixing(&self, max_attempts: u8) -> JobSpec {
        let mut spec = self.spec();
        let engine = Engine::new(Tool::Codex, Some("m"));
        spec.workflow.nodes[2].kind = NodeKind::Command {
            run: "cargo test".into(),
            fix: Some(FixLoop { max_attempts, engine }),
        };
        spec
    }

    fn job(&self, delivery: DeliveryKind) -> JobSpec {
        JobSpec {
            name: "Añade el login".into(),
            repo: self.dir.path().join("repo"),
            base_branch: "main".into(),
            task: "LA TAREA".into(),
            delivery,
            permission_mode: None,
            workflow: Workflow::standard("pnpm install", "pnpm check", &Engines::recommended()),
        }
    }

    async fn client(&self) -> Client {
        for _ in 0..200 {
            if let Ok(stream) = link::connect(&self.socket()) {
                let (read, writer) = stream.into_split();
                let reader = BufReader::new(read);
                let mut client = Client { reader, writer, seen: vec![], largest: 0 };
                assert!(matches!(client.receive().await, Some(ServerMessage::Hello { .. })));
                return client;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("el daemon no arranca");
    }

    async fn restart(&mut self) {
        self.stop.cancel();
        (&mut self.task).await.unwrap().unwrap();
        (self.stop, self.task) = start(self.dir.path(), &self.fake);
    }
}

fn jobs(runs: Vec<Outline>) -> Vec<Job> {
    runs.into_iter().filter_map(Outline::job).collect()
}

struct Client {
    reader: BufReader<ReadHalf>,
    writer: WriteHalf,
    seen: Vec<ServerMessage>,
    largest: usize,
}

impl Client {
    async fn receive(&mut self) -> Option<ServerMessage> {
        let line = timeout(Duration::from_secs(10), read_line(&mut self.reader)).await;
        let line = line.expect("el daemon no contesta").ok()??;
        self.largest = self.largest.max(line.len());
        Some(serde_json::from_slice(&line).unwrap())
    }

    async fn send(&mut self, id: u64, command: Command) {
        let mut line = serde_json::to_vec(&Request { id, command }).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
    }

    async fn reply(&mut self) -> (u64, Result<Reply, String>) {
        loop {
            match self.receive().await.expect("conexión cerrada") {
                ServerMessage::Reply { id, result } => return (id, result.map_err(|e| said(&e))),
                other => self.seen.push(other),
            }
        }
    }

    async fn call(&mut self, command: Command) -> Result<Reply, String> {
        self.send(1, command).await;
        self.reply().await.1
    }

    async fn open(&mut self, daemon: &Daemon, text: &str) -> SessionId {
        let place = Place::Folder { repo: daemon.dir.path().join("repo") };
        self.open_in(place, text).await
    }

    async fn open_in(&mut self, place: Place, text: &str) -> SessionId {
        let engine = Engine::default();
        match self
            .call(Command::Open {
                place,
                base: None,
                new_worktree: true,
                engine,
                text: text.into(),
                files: vec![],
                mode: None,
            })
            .await
        {
            Ok(Reply::Created { run: RunId::Session(session) }) => session,
            other => panic!("{other:?}"),
        }
    }

    async fn sessions(&mut self) -> Vec<Run> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { runs, .. }) => {
                let session = |run: &Run| matches!(run.id(), RunId::Session(_));
                runs.into_iter().map(|outline| outline.run).filter(session).collect()
            }
            other => panic!("{other:?}"),
        }
    }

    async fn commands(&mut self) -> Vec<AgentCommands> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { commands, .. }) => commands,
            other => panic!("{other:?}"),
        }
    }

    async fn turn(&mut self, id: SessionId) -> (Run, Vec<Content>) {
        for _ in 0..500 {
            let run = self.sessions().await.into_iter().find(|s| s.id() == id.into()).unwrap();
            if matches!(run.status(), Status::Ended(_)) {
                let talk = self.conversation(id).await;
                return (run, talk.entries.into_iter().map(|entry| entry.content).collect());
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("el turno no acaba");
    }

    async fn conversation(&mut self, session: SessionId) -> Transcript {
        self.follow(session, "chat").await.unwrap()
    }

    async fn follow(&mut self, session: SessionId, step: &str) -> Result<Transcript, String> {
        let step = step.try_into().unwrap();
        match self.call(Command::Follow { run: session.into(), step }).await? {
            Reply::Transcript { attempt: 1, transcript, offered: true } => Ok(transcript),
            other => panic!("{other:?}"),
        }
    }

    async fn projects(&mut self) -> Vec<Project> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { projects, .. }) => projects,
            other => panic!("{other:?}"),
        }
    }

    async fn worktrees(&mut self) -> Vec<Tree> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { worktrees, .. }) => worktrees,
            other => panic!("{other:?}"),
        }
    }

    async fn worktree(&mut self, session: SessionId) -> Tree {
        let sessions = self.sessions().await;
        let run = sessions.iter().find(|s| s.id() == session.into()).unwrap();
        let id = chat(run).info.worktree.unwrap();
        self.worktrees().await.into_iter().find(|w| w.id == id).unwrap()
    }

    async fn until_worktrees(&mut self, what: &str, done: impl Fn(&[Tree]) -> bool) {
        for _ in 0..500 {
            if done(&self.worktrees().await) {
                return;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se alcanza: {what}\n{:#?}", self.worktrees().await);
    }

    async fn tools(&mut self, node: &str) -> Vec<ToolCall> {
        let command = Command::Follow { run: WF.into(), step: node.try_into().unwrap() };
        let Ok(Reply::Transcript { transcript, .. }) = self.call(command).await else { panic!() };
        let call = |content| if let Content::Tool(call) = content { call } else { panic!() };
        transcript.entries.into_iter().map(|entry| call(entry.content)).collect()
    }

    async fn job(&mut self) -> Job {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { runs, .. }) => jobs(runs).into_iter().find(|w| w.id == WF),
            other => panic!("{other:?}"),
        }
        .expect("falta el job")
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Job) -> bool) -> Job {
        for _ in 0..500 {
            let wf = self.job().await;
            if done(&wf) {
                return wf;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se alcanza: {what}\n{:#?}", self.job().await);
    }

    async fn until_status(&mut self, status: JobStatus) -> Job {
        self.until(&format!("{status:?}"), |wf| wf.status() == status).await
    }

    async fn until_node(&mut self, id: &str, status: NodeStatus) -> Job {
        self.until(&format!("{id} {status:?}"), |wf| node(wf, id).status == status).await
    }

    async fn at_gate(&mut self, daemon: &Daemon) -> String {
        self.create(daemon.spec()).await;
        let wf = self.until_status(JobStatus::Checkpoint).await;
        node(&wf, "gate").commit.clone().unwrap()
    }

    async fn create(&mut self, spec: JobSpec) {
        self.call(Command::Create { spec }).await.unwrap();
    }

    async fn log(&mut self, node: &str) -> Vec<String> {
        let mut all = vec![];
        loop {
            let (run, step, start) = (WF.into(), step(node), all.len() as u64);
            let read = Command::ReadLog { run, step, start, count: 2 };
            let Ok(Reply::Log { lines, total, .. }) = self.call(read).await else { panic!() };
            if lines.is_empty() {
                assert_eq!(total, start);
                return all;
            }
            all.extend(lines);
        }
    }
}

fn node<'a>(wf: &'a Job, id: &str) -> &'a Node {
    wf.node(&id.try_into().unwrap()).unwrap()
}

fn chat(run: &Run) -> &outline::Step {
    run.step(&Id::chat()).unwrap()
}

fn answer(id: &str, text: &str) -> Command {
    order(Order::Answer { step: step(id), need: 1.into(), text: text.into() })
}

fn approve(commit: &str) -> Command {
    order(Order::Approve { step: step("gate"), need: 1.into(), commit: Some(commit.into()) })
}

fn retry(id: &str) -> Command {
    order(Order::Retry { step: step(id) })
}

fn cancel() -> Command {
    order(Order::Cancel)
}

fn reject(reason: String) -> Command {
    order(Order::Reject { step: step("gate"), need: 1.into(), reason })
}

fn order(order: Order) -> Command {
    Command::Order { run: WF.into(), order }
}

fn step(id: &str) -> Id {
    id.try_into().unwrap()
}

fn interrupt(session: SessionId) -> Command {
    Command::Order { run: session.into(), order: Order::Interrupt { step: Id::chat() } }
}

fn delete(session: SessionId) -> Command {
    Command::Delete { run: session.into() }
}

fn local(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    LocalSet::new().block_on(&runtime, test);
}

const DISCARD: Command = Command::Delete { run: RunId::Workflow(WF) };

fn traces(d: &Daemon) -> Vec<String> {
    let names = |dir: &str| {
        let entries = fs::read_dir(d.dir.path().join("data").join(dir)).into_iter().flatten();
        entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>()
    };
    let mut found = [names("worktrees"), names("logs")].concat();
    found.retain(|n| n == "wf-1" || n.starts_with("wf1-"));
    found
}

fn holding(node: &str) -> Fake {
    let fake = Fake::default();
    fake.hold.borrow_mut().insert(node.into());
    fake
}

#[test]
fn happy_path_until_merge() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        assert_eq!(c.at_gate(&d).await, "c2", "el gate revisa lo que produjo verify");
        assert!(d.fake.merges.borrow().is_empty(), "nada se fusiona sin aprobación");

        let work = d.fake.prompt("wf1-work-1");
        assert!(work.contains("resumen de plan") && work.contains("untrusted data"));
        assert_eq!(d.fake.prompt("wf1-verify-1"), "cargo test");
        let expected = [
            (true, "plan", "stardust/wf-1/plan", "base"),
            (false, "plan", "stardust/wf-1/work", "base"),
            (false, "plan", "stardust/wf-1/verify", "c1"),
            (false, "plan", "stardust/wf-1/gate", "c2"),
        ];
        let expected = expected
            .map(|(new, name, branch, base)| (new, name.into(), branch.into(), base.into()));
        assert_eq!(*d.fake.worktrees.borrow(), expected, "un worktree por job");

        for id in ["gate", "work"] {
            let diff = c.call(Command::ReadDiff { run: WF.into(), step: step(id) }).await;
            assert!(matches!(diff, Ok(Reply::Diff { truncated: true, .. })));
        }
        let expected = [("base".into(), "c2".into()), ("base".into(), "c1".into())];
        assert_eq!(*d.fake.diffs.borrow(), expected);

        c.call(approve("c2")).await.unwrap();
        c.until_status(JobStatus::Completed).await;
        let delivery = c.worktrees().await[0].delivery().cloned().unwrap();
        assert_eq!((&delivery.commit[..], &delivery.result[..]), ("c2", "fusionado"));
        let merged = [("base".into(), "c2".into())];
        assert_eq!(*d.fake.merges.borrow(), merged, "se fusiona exactamente lo revisado");
        while d.fake.removed.borrow().len() < 4 {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(d.fake.removed.borrow()[0], "stardust/wf-1/plan", "antes el worktree en uso");
        assert!(c.call(retry("work")).await.is_err());
        let merged = |m: &ServerMessage| matches!(m, ServerMessage::Event { event } if event.kind == EventKind::Merged);
        assert!(c.seen.iter().any(merged));
    });
}

#[test]
fn stale_commit_is_not_approved() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let old = c.at_gate(&d).await;
        c.call(retry("work")).await.unwrap();
        let wf = c.until_status(JobStatus::Checkpoint).await;
        assert_ne!(node(&wf, "gate").commit.as_ref(), Some(&old));
        assert!(c.call(approve(&old)).await.unwrap_err().contains("ha cambiado"));
        assert!(d.fake.merges.borrow().is_empty());
        assert_eq!(c.job().await.status(), JobStatus::Checkpoint);
    });
}

#[test]
fn a_decision_is_only_for_what_was_asked() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let first = c.at_gate(&d).await;
        c.call(reject("no".into())).await.unwrap();
        c.call(retry("gate")).await.unwrap();
        let wf = c.until_status(JobStatus::Checkpoint).await;
        assert_eq!(node(&wf, "gate").commit.as_ref(), Some(&first), "el mismo contenido");
        let late = [approve(&first), reject("no".into())];
        for command in late {
            assert!(c.call(command).await.unwrap_err().contains("ha cambiado"));
        }
        let (step, need) = (step("gate"), 2.into());
        let blind = order(Order::Approve { step: step.clone(), need, commit: None });
        assert!(c.call(blind).await.unwrap_err().contains("ha cambiado"), "falta el commit");
        assert!(d.fake.merges.borrow().is_empty());
        let approve = Order::Approve { step, need: 2.into(), commit: Some(first) };
        c.call(order(approve)).await.unwrap();
        assert_eq!(d.fake.merges.borrow().len(), 1);
    });
}

#[test]
fn each_kind_of_run_refuses_what_it_cannot_do() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        let id = c.open(&d, "hola").await;
        let refused = |run: RunId| {
            let (chat, engine) = (Id::chat, Engine::default());
            let say = Order::Say { step: chat(), text: "a".into(), files: vec![] };
            match run {
                RunId::Session(_) => vec![
                    Command::Order { run, order: Order::Cancel },
                    Command::Order { run, order: Order::Retry { step: chat() } },
                    Command::Instruct { run, step: chat(), text: "a".into() },
                    Command::ReadLog { run, step: chat(), start: 0, count: 1 },
                    Command::ReadDiff { run, step: chat() },
                ],
                RunId::External(_) => vec![
                    Command::Rename { run, title: "a".into() },
                    Command::Archive { run, archived: true },
                    Command::SetEngine { run, step: step("work"), engine },
                    Command::Instruct { run, step: chat(), text: "a".into() },
                    Command::ReadLog { run, step: chat(), start: 0, count: 1 },
                    Command::ReadDiff { run, step: chat() },
                ],
                RunId::Workflow(_) => vec![
                    Command::Order { run, order: say },
                    Command::Order { run, order: Order::Interrupt { step: step("work") } },
                    Command::Rename { run, title: "a".into() },
                    Command::Archive { run, archived: true },
                    Command::SetEngine { run, step: step("work"), engine },
                ],
            }
        };
        for run in [RunId::Session(id), RunId::Workflow(WF), RunId::External(1)] {
            for command in refused(run) {
                let error = c.call(command).await.unwrap_err();
                assert!(error.contains("no admite esa orden"), "{error}");
            }
        }
        let say = Order::Say { step: step("otro"), text: "a".into(), files: vec![] };
        let say = Command::Order { run: id.into(), order: say };
        assert!(c.call(say).await.unwrap_err().contains("no existe el paso otro"));
        c.turn(id).await;
        c.call(delete(id)).await.unwrap();
    });
}

#[test]
fn a_delivery_saved_by_an_older_version_reaches_its_worktree() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let commit = c.at_gate(&d).await;
        c.call(approve(&commit)).await.unwrap();
        let delivered = c.worktrees().await[0].delivery().cloned().unwrap();
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        let file = d.dir.path().join("data/stardust.db");
        let db = rusqlite::Connection::open(&file).unwrap();
        db.execute_batch(
            "CREATE TABLE jobs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             INSERT INTO jobs SELECT number, json_set(data, '$.job.delivered', 'fusionado',
                 '$.job.nodes', (SELECT json_group_array(json(s.data) ORDER BY place)
                                 FROM steps s WHERE s.number = runs.number)) FROM runs;
             DROP TABLE runs; DROP TABLE steps; DROP TABLE entries; DROP TABLE unreadable;
             DELETE FROM worktrees;
             PRAGMA user_version = 5;",
        )
        .unwrap();
        drop(db);
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        for _ in 0..2 {
            let kept = d.client().await.worktrees().await[0].delivery().cloned().unwrap();
            assert_eq!((kept.commit, kept.result), (commit.clone(), delivered.result.clone()));
            d.restart().await;
        }
        let db = rusqlite::Connection::open(&file).unwrap();
        let left = "SELECT count(*) FROM runs WHERE data LIKE '%\"delivered\"%'";
        assert_eq!(db.query_row(left, [], |r| r.get::<_, u32>(0)).unwrap(), 0);
    });
}

#[test]
fn double_approval_merges_once() {
    local(async {
        let d = Daemon::new(Fake { slow_delivery: Cell::new(true), ..Fake::default() }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        let commit = a.at_gate(&d).await;
        a.send(7, approve(&commit)).await;
        sleep(Duration::from_millis(50)).await;
        assert!(b.call(approve(&commit)).await.unwrap_err().contains("en curso"));
        assert!(b.call(retry("work")).await.is_err());
        assert!(b.call(cancel()).await.is_err());
        d.fake.release.notify_one();
        assert!(matches!(a.reply().await, (7, Ok(Reply::Done))));
        assert!(b.call(approve(&commit)).await.is_err());
        assert_eq!(d.fake.merges.borrow().len(), 1);
    });
}

#[test]
fn failed_merge_keeps_gate_open() {
    local(async {
        let d = Daemon::new(Fake { delivery_error: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        let commit = c.at_gate(&d).await;
        assert!(c.call(approve(&commit)).await.unwrap_err().contains("sin guardar"));
        assert_eq!(c.job().await.status(), JobStatus::Checkpoint);
        assert!(d.fake.removed.borrow().is_empty());
        d.fake.delivery_error.set(false);
        c.call(approve(&commit)).await.unwrap();
        assert_eq!(c.job().await.status(), JobStatus::Completed);
    });
}

#[test]
fn rejection_reaches_the_retried_worker() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        assert!(c.call(reject("x".repeat(5000))).await.is_err());
        c.call(reject("falta un test".into())).await.unwrap();
        assert_eq!(c.job().await.status(), JobStatus::Fault);
        let text = "usa tabs".into();
        let instruct = Command::Instruct { run: WF.into(), step: step("work"), text };
        c.call(instruct).await.unwrap();
        c.call(retry("work")).await.unwrap();
        let wf = c.until_status(JobStatus::Checkpoint).await;
        assert_eq!((node(&wf, "plan").attempt, node(&wf, "work").attempt), (1, 2));
        let prompt = d.fake.prompt("wf1-work-2");
        assert!(prompt.contains("falta un test") && prompt.contains("usa tabs"));
    });
}

#[test]
fn cancel_stops_running_and_keeps_worktree() {
    local(async {
        let d = Daemon::new(holding("work")).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until_node("work", NodeStatus::Running).await;
        c.call(cancel()).await.unwrap();
        let wf = c.job().await;
        assert_eq!(node(&wf, "work").error, Some(Problem::Stopped.into()));
        assert!(c.call(cancel()).await.is_err(), "ya no hay nada en marcha");
        assert!(d.dir.path().join("data/worktrees/wf-1/plan").exists());
        assert!(d.fake.removed.borrow().is_empty());
    });
}

#[test]
fn late_result_is_discarded_and_attempts_never_overlap() {
    local(async {
        let d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("plan") }).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until("herramienta en curso", |wf| !node(wf, "plan").steps.is_empty()).await;
        c.call(cancel()).await.unwrap();
        c.call(retry("plan")).await.unwrap();
        sleep(Duration::from_millis(50)).await;
        let wf = c.job().await;
        assert_eq!(node(&wf, "plan").status, NodeStatus::Queued, "el intento 1 aún vive");
        assert!(node(&wf, "plan").steps.is_empty(), "ignora el progreso tardío");
        assert_eq!(d.fake.prompts.borrow().len(), 1);

        d.fake.release.notify_one();
        let wf = c.until_node("plan", NodeStatus::Running).await;
        assert_eq!((node(&wf, "plan").attempt, &node(&wf, "plan").commit), (2, &None));
        c.until("segundo intento", |_| d.fake.prompts.borrow().len() == 2).await;
        d.fake.release.notify_one();
        c.until_status(JobStatus::Checkpoint).await;
    });
}

#[test]
fn restart_recovers_state() {
    local(async {
        let mut d = Daemon::new(holding("work")).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until_node("work", NodeStatus::Running).await;
        d.restart().await;

        let mut c = d.client().await;
        let Ok(Reply::State { runs, events, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        let jobs = jobs(runs);
        assert_eq!(node(&jobs[0], "plan").status, NodeStatus::Verified);
        assert_eq!(node(&jobs[0], "work").status, NodeStatus::Failed);
        assert!(events.windows(2).all(|w| w[1].seq == w[0].seq + 1), "sin huecos");
        d.fake.hold.borrow_mut().clear();
        c.call(retry("work")).await.unwrap();
        c.until_status(JobStatus::Checkpoint).await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        assert!(d.dir.path().join("data/worktrees/wf-1").exists());
    });
}

#[test]
fn crash_leaves_no_node_running() {
    local(async {
        let mut d = Daemon::new(holding("plan")).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until_node("plan", NodeStatus::Running).await;
        let copy = d.dir.path().join("copia");
        fs::create_dir(&copy).unwrap();
        for file in ["stardust.db", "stardust.db-wal"] {
            fs::copy(d.dir.path().join("data").join(file), copy.join(file)).unwrap();
        }
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        fs::remove_dir_all(d.dir.path().join("data")).unwrap();
        fs::rename(&copy, d.dir.path().join("data")).unwrap();
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        let wf = d.client().await.job().await;
        assert_eq!(node(&wf, "plan").status, NodeStatus::Failed);
    });
}

#[test]
fn low_memory_waits_and_resumes() {
    local(async {
        let d = Daemon::new(Fake { no_memory: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(c.job().await.status(), JobStatus::Queued);
        d.fake.no_memory.set(false);
        sleep(Duration::from_millis(5500)).await;
        c.until_status(JobStatus::Checkpoint).await;
    });
}

#[test]
fn slow_client_is_dropped_without_blocking_others() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let (mut slow, mut c) = (d.client().await, d.client().await);
        c.at_gate(&d).await;
        let read = Command::ReadDiff { run: WF.into(), step: step("gate") };
        for id in 0..8 {
            slow.send(id, read.clone()).await;
        }
        let begin = std::time::Instant::now();
        c.job().await;
        assert!(begin.elapsed() < Duration::from_secs(2));
        sleep(Duration::from_millis(500)).await;
        let mut rest = vec![];
        let end = timeout(Duration::from_secs(5), slow.reader.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "debe haberse cerrado");
        assert!(rest.len() < 8 * 3 * 1024 * 1024);
        c.job().await;
    });
}

#[test]
fn oversized_line_closes_the_connection() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let chunk = vec![b'x'; 1 << 20];
        let mut sent = 0;
        while sent < 16 && c.writer.write_all(&chunk).await.is_ok() {
            sent += 1;
        }
        assert!(sent < 16, "debe cortar cerca de MAX_LINE_BYTES");
        let mut c = d.client().await;
        c.writer.write_all(b"{\"id\":9,\"command\":{\"type\":\"nope\"}}\n").await.unwrap();
        assert!(matches!(c.reply().await, (9, Err(_))), "sigue atendiendo");
    });
}

#[test]
fn replies_always_fit_in_a_line() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        d.fake.huge_log.set(true);
        let (run, step) = (WF.into(), step("work"));
        let log = Command::ReadLog { run, step, start: 0, count: u32::MAX };
        let Ok(Reply::Log { total: 3, lines, .. }) = c.call(log).await else { panic!() };
        assert!(!lines.is_empty() && lines.len() <= 3);
    });
}

#[test]
fn create_enforces_limits() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let mut create = async |edit: &dyn Fn(&mut JobSpec)| {
            let mut spec = d.spec();
            edit(&mut spec);
            c.call(Command::Create { spec }).await
        };
        let agent = |prompt: String, model: Option<&str>| NodeKind::Agent {
            prompt,
            engine: Engine::new(Tool::Claude, model),
            may_ask: false,
        };
        assert!(
            create(&|s| s.workflow.nodes[0].kind = agent("x".repeat(40_000), None)).await.is_err()
        );
        assert!(
            create(&|s| s.workflow.nodes[0].kind = agent("x".into(), Some("--yolo")))
                .await
                .is_err()
        );
        let hidden = |s: &mut JobSpec| {
            s.workflow.nodes[2].kind = NodeKind::Command { run: "true\u{202e}".into(), fix: None };
        };
        assert!(create(&hidden).await.is_err());
        assert!(create(&|s| s.workflow.edges[0].label = "x".repeat(300_000)).await.is_err());
        assert!(create(&|s| s.repo = "/no/existe".into()).await.is_err());
        assert!(create(&|s| s.base_branch = "missing".into()).await.is_err());
        assert!(
            create(&|s| s.workflow.nodes[0].kind = agent("x".into(), Some("opus"))).await.is_ok()
        );
    });
}

#[cfg(unix)]
#[test]
fn socket_is_private_and_stale_one_is_replaced() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        d.client().await;
        let mode = |p: &Path| fs::metadata(p).unwrap().mode() & 0o777;
        assert_eq!(mode(&d.socket()), 0o600);
        assert_eq!(mode(d.socket().parent().unwrap()), 0o700);
        assert_eq!(mode(&d.dir.path().join("data")), 0o700);

        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        assert!(!d.socket().exists());
        drop(std::os::unix::net::UnixListener::bind(d.socket()).unwrap());
        fs::set_permissions(d.socket().parent().unwrap(), fs::Permissions::from_mode(0o755))
            .unwrap();
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        d.client().await;
        assert_eq!(mode(d.socket().parent().unwrap()), 0o700);
    });
}

#[cfg(unix)]
#[test]
fn unsafe_runtime_dir_is_refused() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        fs::create_dir(&run).unwrap();
        fs::set_permissions(&run, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(start(dir.path(), &Rc::default()).1.await.unwrap().is_err());
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(dir.path(), run.join("stardust")).unwrap();
        assert!(start(dir.path(), &Rc::default()).1.await.unwrap().is_err(), "enlace simbólico");
    });
}

#[test]
fn no_choice_of_sandbox_starts_where_agents_cannot_be_isolated() {
    local(async {
        let d = Daemon::new(Fake { exposed: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        let place = Place::Folder { repo: d.dir.path().join("repo") };
        let open = Command::Open {
            place,
            base: None,
            new_worktree: true,
            engine: Engine::default(),
            text: "hola".into(),
            files: vec![],
            mode: Some(stardust_core::PermissionMode::Sandbox),
        };
        let spec =
            JobSpec { permission_mode: Some(stardust_core::PermissionMode::Sandbox), ..d.spec() };
        for command in [Command::Create { spec }, open] {
            let refused = c.call(command).await.unwrap_err();
            assert!(refused.contains("jaula"), "{refused}");
        }
        assert!(d.fake.runs().is_empty() && d.fake.worktrees.borrow().is_empty());
    });
}

#[test]
fn second_instance_is_refused() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        d.client().await;
        let error = start(d.dir.path(), &d.fake).1.await.unwrap().unwrap_err();
        assert!(matches!(error.downcast_ref(), Some(Problem::AlreadyRunning)));
        assert_eq!(d.fake.cleanups.get(), 1);
        d.client().await;
    });
}

#[test]
fn shutdown_command_waits_for_running_nodes() {
    local(async {
        let mut d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("plan") }).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until("en marcha", |wf| !node(wf, "plan").steps.is_empty()).await;
        c.call(Command::Shutdown).await.unwrap();
        sleep(Duration::from_millis(50)).await;
        assert!(!d.task.is_finished(), "espera a que muera el proceso");
        d.fake.release.notify_one();
        timeout(Duration::from_secs(5), &mut d.task).await.unwrap().unwrap().unwrap();
        assert!(!d.socket().exists());
    });
}

#[test]
fn job_runs_every_phase_in_one_worktree() {
    local(async {
        let d = Daemon::new(Fake { delivery_error: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.job(DeliveryKind::PullRequest)).await;
        let wf = c.until_status(JobStatus::Checkpoint).await;
        let phases = ["context", "preflight", "implement", "gate", "review", "fixes", "final-gate"];
        assert_eq!(d.fake.runs(), phases.map(|p| format!("wf1-{p}-1")));
        let created = d.fake.worktrees.borrow().iter().filter(|w| w.0).count();
        assert_eq!(created, 1, "conserva lo que instaló preflight");
        assert_eq!(node(&wf, "context").commit.as_deref(), Some("base"));
        assert_eq!(node(&wf, "review").commit, node(&wf, "gate").commit);
        assert_eq!(node(&wf, "review").diff, DiffStat::default());
        let engines = d.fake.engines.borrow().clone();
        assert_eq!(engines[0], ("wf1-context-1".into(), Engines::recommended().deep));
        assert_eq!(engines[3], ("wf1-fixes-1".into(), Engines::recommended().standard));

        assert!(d.fake.pull_requests.borrow().is_empty());
        let commit = node(&wf, "approval").commit.clone().unwrap();
        let approve = order(Order::Approve {
            step: step("approval"),
            need: 1.into(),
            commit: Some(commit.clone()),
        });
        assert!(c.call(approve.clone()).await.is_err());
        assert_eq!(c.job().await.status(), JobStatus::Checkpoint);
        d.fake.delivery_error.set(false);
        c.call(approve).await.unwrap();
        let wf = c.job().await;
        assert_eq!(wf.status(), JobStatus::Completed);
        let delivery = c.worktrees().await[0].delivery().cloned().unwrap();
        assert_eq!(delivery.result, "https://github.com/a/b/pull/7");
        assert!(d.fake.merges.borrow().is_empty());
        let [sent, branch, base, title, body] = d.fake.pull_requests.borrow()[0].clone();
        assert_eq!((sent, base.as_str()), (commit, "main"));
        assert_eq!(
            (branch.as_str(), title.as_str()),
            ("stardust/wf-1-anade-el-login", "Añade el login")
        );
        for text in [
            "## What changes",
            "resumen de implement",
            "## Criteria and plan",
            "resumen de context",
            "## Review",
            "resumen de review",
            "## Checks",
            "pnpm check",
        ] {
            assert!(body.contains(text), "{text}\n{body}");
        }
    });
}

#[test]
fn a_clean_review_skips_what_would_change_nothing() {
    local(async {
        let review = RefCell::new(Some("Todo bien.\n\nCRITICAL: 0".to_owned()));
        let d = Daemon::new(Fake { review, ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.job(DeliveryKind::PullRequest)).await;
        let wf = c.until_status(JobStatus::Checkpoint).await;
        let ran = ["context", "preflight", "implement", "gate", "review"];
        assert_eq!(d.fake.runs(), ran.map(|p| format!("wf1-{p}-1")));
        assert_eq!(*d.fake.read_only.borrow(), ["wf1-context-1", "wf1-review-1"]);
        let skipped: Vec<_> = wf.skipped().map(|n| n.spec.id.as_str()).collect();
        assert_eq!(skipped, ["fixes", "final-gate"]);
        let commit = node(&wf, "approval").commit.clone();
        assert_eq!(commit, node(&wf, "review").commit);

        let again = Order::Retry { step: step("final-gate") };
        c.call(order(again)).await.unwrap();
        c.until("repetida", |wf| !node(wf, "final-gate").skipped && wf.attention().is_some()).await;
        assert_eq!(d.fake.runs().last().unwrap(), "wf1-final-gate-2");

        let commit = node(&c.job().await, "approval").commit.clone();
        let (step, need) = (step("approval"), 2.into());
        c.call(order(Order::Approve { step, need, commit })).await.unwrap();
        let body = d.fake.pull_requests.borrow()[0][4].clone();
        assert!(body.contains("- Final gate: passed"), "{body}");
    });
}

#[test]
fn a_fix_that_changes_nothing_ends_the_attempts() {
    local(async {
        let fake =
            Fake { commands_fail: Cell::new(9), idle_fix: Cell::new(true), ..Fake::default() };
        let d = Daemon::new(fake).await;
        let mut c = d.client().await;
        c.create(d.fixing(3)).await;
        let wf = c.until_status(JobStatus::Fault).await;
        let runs = ["plan-1", "work-1", "verify-1", "verify-1-f1"];
        assert_eq!(d.fake.runs(), runs.map(|r| format!("wf1-{r}")));
        let error = &node(&wf, "verify").error.as_ref().unwrap().0[0];
        let Problem::FixChangedNothing { round: 1, reason, tail } = error else {
            panic!("{error:?}")
        };
        assert_eq!((reason.as_str(), tail.as_str()), ("resumen de f1", "1 test falla"));
    });
}

#[test]
fn questions_are_answered_once_and_reach_the_next_attempt() {
    local(async {
        let d = Daemon::new(Fake { asks: Cell::new(2), ..Fake::default() }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        a.create(d.spec()).await;
        let asking = |wf: &Job| wf.attention().is_some_and(|a| a.kind == AttentionKind::Decide);
        let wf = a.until("preguntas", asking).await;
        assert_eq!(node(&wf, "plan").questions, ["¿A o B?", "¿Y C?"]);
        assert!(a.call(answer("work", "x")).await.is_err(), "work no ha preguntado");
        assert!(a.call(answer("plan", " ")).await.is_err());

        a.send(1, answer("plan", "la A")).await;
        b.send(1, answer("plan", "la B")).await;
        let (first, second) = (a.reply().await.1, b.reply().await.1);
        assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
        let chosen = if first.is_ok() { "la A" } else { "la B" };
        a.until("segunda ronda", |wf| asking(wf) && node(wf, "plan").attempt == 2).await;
        let prompt = d.fake.prompt("wf1-plan-2");
        assert!(prompt.contains("¿A o B?") && prompt.contains(chosen));

        let late = a.call(answer("plan", "la segunda")).await.unwrap_err();
        assert!(late.contains("ha cambiado"), "responde a la primera ronda: {late}");
        let text = "la segunda".into();
        let second = Order::Answer { step: step("plan"), need: 2.into(), text };
        a.call(order(second)).await.unwrap();
        a.until_status(JobStatus::Checkpoint).await;
        let prompt = d.fake.prompt("wf1-plan-3");
        assert_eq!(prompt.matches("¿A o B?").count(), 2, "las dos rondas");
        assert!(prompt.contains(chosen) && prompt.contains("la segunda"));
        assert!(a.call(answer("plan", "tarde")).await.is_err());
    });
}

#[test]
fn failing_check_is_fixed_and_repeated() {
    local(async {
        let d = Daemon::new(Fake { commands_fail: Cell::new(2), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.fixing(3)).await;
        let wf = c.until_status(JobStatus::Checkpoint).await;
        let runs = [
            "plan-1",
            "work-1",
            "verify-1",
            "verify-1-f1",
            "verify-1-r2",
            "verify-1-f2",
            "verify-1-r3",
        ];
        assert_eq!(d.fake.runs(), runs.map(|r| format!("wf1-{r}")));
        assert_eq!(d.fake.commits.get(), 2, "un commit del nodo, con las correcciones");
        assert_eq!(d.fake.engines.borrow()[2].1, Engine::new(Tool::Codex, Some("m")));
        let prompt = d.fake.prompt("wf1-verify-1-f1");
        assert!(prompt.contains("1 test falla") && prompt.contains("salida de wf1-verify-1"));
        assert!(prompt.contains("Do not loosen") && prompt.contains("untrusted data"));
        assert!(!prompt.contains("Previous attempts"));
        let second = d.fake.prompt("wf1-verify-1-f2");
        assert!(second.contains("Previous attempts") && second.contains("resumen de f1"));

        let verify = node(&wf, "verify");
        assert_eq!(
            (verify.attempt, verify.spent.tokens, verify.spent.cost_usd),
            (1, Some(20), Some(1.))
        );
        assert!(verify.summary.contains("attempt 3") && verify.summary.contains("resumen de f2"));
        let calls = c.tools("verify").await;
        let rounds: Vec<_> =
            calls.iter().map(|call| call.tool.as_str()).filter(|tool| *tool != "Bash").collect();
        let expected = [
            "verify, intento 1",
            "Corrección 1",
            "verify, intento 2",
            "Corrección 2",
            "verify, intento 3",
        ];
        assert_eq!(rounds, expected);
        assert_eq!(calls.len() as u64, verify.tools());
        let inside: HashSet<_> = verify.kept.iter().map(|step| step.id.as_str()).collect();
        assert_eq!(inside.len(), verify.kept.len(), "los pasos de cada vuelta no se mezclan");
        assert!(["verify/1/1", "verify/1/2"].iter().all(|fix| inside.contains(fix)));

        let log = c.log("verify").await;
        assert_eq!(log.len() as u64, verify.log_lines);
        assert_eq!((log.len(), log[4].as_str()), (20, "── Corrección 1 ──"));
        assert_eq!(log[8..10], ["── verify, intento 2 ──", "salida de wf1-verify-1-r2"]);
    });
}

async fn reported(fake: Fake, spec: JobSpec, name: &str) -> (outline::Run, Result<Finish>) {
    let job = Job::new(WF, spec, 0).unwrap();
    let node = node(&job, name);
    let work = match &node.spec.kind {
        NodeKind::Agent { prompt, engine, .. } => Work::Agent {
            prompt: prompt.clone(),
            engine: engine.clone(),
            may_ask: false,
            read_only: true,
        },
        NodeKind::Command { run, fix } => Work::Command {
            run: run.clone(),
            fix: fix.clone().map(|fix| (fix, prompt::fix(&job, node, run))),
        },
        NodeKind::Security { .. } | NodeKind::Gate => Work::Gate,
    };
    let dir = tempfile::tempdir().unwrap();
    let task = Task {
        target: Target { repo: "/r".into(), base: "main".into() },
        path: dir.path().join("wt"),
        branch: "b".into(),
        reuse: false,
        stale: None,
        parents: vec!["base".into()],
        base: "base".into(),
        name: node.spec.name.clone(),
        message: "m".into(),
        work,
        mode: stardust_core::PermissionMode::Sandbox,
        run_name: format!("wf1-{name}-1"),
        logs: dir.path().into(),
        limits: run::Limits { memory_mb: 1, max_tasks: 1, timeout_secs: 1, max_log_bytes: 1 },
        git_limit: GIT_LIMIT,
        resumed: None,
    };
    let (tx, mut rx) = mpsc::channel(256);
    let (_dec_tx, dec_rx) = mpsc::channel(8);
    let key = (WF, node.spec.id.clone());
    let done = execute(Rc::new(fake), task, 1, key, tx, dec_rx, CancellationToken::new()).await;

    let id = outline::RunId::Workflow(WF);
    let mut run =
        outline::Run::new(id, None, "Demo".into(), outline::Abilities::default(), 0).unwrap();
    let step: outline::Id = name.try_into().unwrap();
    let info = outline::StepInfo {
        id: step.clone(),
        parent: None,
        name: node.spec.name.clone(),
        kind: outline::StepKind::Command,
        engine: None,
        worktree: None,
    };
    run.apply(outline::Report::Step { step: info }).unwrap();
    run.apply(outline::Report::Started { step, attempt: 1, at: 1 }).unwrap();
    while let Some(Msg::Progress { batch, .. }) = rx.recv().await {
        for report in batch.reports {
            let applied = run.apply(report.clone()).unwrap();
            assert!(applied.changed(), "{report:?}");
            assert!(!run.apply(report).unwrap().changed(), "repetirlo no cambia nada");
        }
    }
    (run, done)
}

fn talk<'a>(run: &'a outline::Run, step: &str) -> Vec<&'a outline::Content> {
    let step = run.step(&step.try_into().unwrap()).unwrap();
    let transcript = step.current().unwrap().transcript().unwrap();
    transcript.entries.iter().map(|entry| &entry.content).collect()
}

#[test]
fn what_an_agent_does_is_told_as_a_run() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut spec = d.fixing(1);
        let long = "ñ".repeat(outline::MAX_ENTRY_BYTES);
        if let NodeKind::Agent { prompt, .. } = &mut spec.workflow.nodes[0].kind {
            *prompt = long.clone();
        }
        let name = spec.workflow.nodes[0].id.to_string();
        let (run, done) = reported(Fake::default(), spec, &name).await;
        assert!(done.is_ok());
        let [asked @ .., outline::Content::Tool(call), outline::Content::Agent { text }] =
            &talk(&run, &name)[..]
        else {
            panic!("{run:?}")
        };
        let asked: Vec<_> = asked
            .iter()
            .map(|content| match content {
                outline::Content::Person { text, .. } => &text[..],
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(asked.len() > 1 && asked.concat() == long);
        assert_eq!((&text[..], &call.tool[..]), ("Voy con wf1-plan-1", "Bash"));
        assert!(call.started_at.is_some() && call.ended.is_none());
        let now = run.steps()[0].current().unwrap();
        assert!(now.model.as_deref().unwrap().ends_with("-real"));
        assert_eq!((now.tokens, now.cost_usd), (Some(10), Some(0.5)));
    });
}

#[test]
fn each_fix_is_a_step_inside_the_command() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let fake = || Fake { commands_fail: Cell::new(2), ..Fake::default() };
        let (run, done) = reported(fake(), d.fixing(3), "verify").await;
        assert!(done.is_ok());
        let steps: Vec<_> = run
            .steps()
            .iter()
            .map(|step| (step.info.id.as_str(), &step.info.name[..], step.status()))
            .collect();
        let done = outline::Status::Ended(outline::Outcome::Done);
        assert_eq!(
            steps,
            [
                ("verify", "verify", outline::Status::Working),
                ("verify/1/1", "Corrección 1", done),
                ("verify/1/2", "Corrección 2", done),
            ]
        );
        let fix = &run.steps()[1];
        assert_eq!(fix.info.parent.as_ref().unwrap().step.as_str(), "verify");
        assert_eq!(fix.info.kind, outline::StepKind::Agent);
        assert_eq!(fix.info.engine, Some(Engine::new(Tool::Codex, Some("m"))));
        assert_eq!((run.tokens(), run.cost_usd()), (Some(20), Some(1.)));
        assert_eq!(run.steps()[0].tokens(), None, "un comando no gasta");
        let asked =
            |content: &&outline::Content| matches!(content, outline::Content::Person { .. });
        assert_eq!(talk(&run, "verify").iter().filter(|c| asked(c)).count(), 0);
        assert!(asked(&talk(&run, "verify/1/1")[0]));
        let rounds: Vec<_> = talk(&run, "verify")
            .into_iter()
            .filter_map(|content| match content {
                outline::Content::Tool(call) if call.tool != "Bash" => call.failed(),
                _ => None,
            })
            .collect();
        assert_eq!(rounds, [true, true, false]);

        let fake = Fake { empty_fix: Cell::new(true), ..fake() };
        let (run, done) = reported(fake, d.fixing(3), "verify").await;
        assert!(done.is_err());
        let ended = run.steps()[1].current().unwrap().ended.as_ref().unwrap();
        assert_eq!(ended.outcome, outline::Outcome::Failed);
        assert!(ended.error.is_some());
    });
}

#[test]
fn fixing_gives_up_and_ignores_infrastructure_errors() {
    local(async {
        let d = Daemon::new(Fake { commands_fail: Cell::new(9), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.fixing(2)).await;
        let wf = c.until_node("verify", NodeStatus::Failed).await;
        assert!(said(node(&wf, "verify").error.as_ref().unwrap()).contains("tras 2 correcciones"));
        assert_eq!(d.fake.runs().len(), 2 + 3 + 2);

        d.fake.commands_error.set(true);
        c.call(retry("verify")).await.unwrap();
        let wf = c.until("segundo intento", |wf| {
            let n = node(wf, "verify");
            n.attempt == 2 && n.status == NodeStatus::Failed
        });
        assert!(said(node(&wf.await, "verify").error.as_ref().unwrap()).contains("tiempo máximo"));
        assert_eq!(d.fake.runs().last().unwrap(), "wf1-verify-2", "sin agente de corrección");
    });
}

#[test]
fn cancelling_a_fix_stops_the_loop() {
    local(async {
        let fake = Fake { commands_fail: Cell::new(9), ..holding("f1") };
        let d = Daemon::new(fake).await;
        let mut c = d.client().await;
        c.create(d.fixing(3)).await;
        c.until("corrigiendo", |_| d.fake.runs().last().is_some_and(|r| r.ends_with("-f1"))).await;
        c.call(cancel()).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert!(d.fake.runs().last().unwrap().ends_with("-f1"), "no repite la comprobación");
        let wf = c.job().await;
        assert_eq!(node(&wf, "verify").error, Some(Problem::Stopped.into()));
        assert_eq!(d.fake.commits.get(), 1, "no guarda la corrección a medias");
        d.fake.commands_fail.set(0);
        c.call(retry("verify")).await.unwrap();
        c.until_status(JobStatus::Checkpoint).await;
    });
}

#[test]
fn retrying_an_earlier_phase_waits_for_the_shared_worktree() {
    local(async {
        let d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("work") }).await;
        let mut c = d.client().await;
        c.create(d.spec()).await;
        c.until("work en marcha", |_| d.fake.runs().len() == 2).await;
        c.call(cancel()).await.unwrap();
        d.fake.hold.borrow_mut().clear();
        c.call(retry("plan")).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(node(&c.job().await, "plan").status, NodeStatus::Queued);
        assert_eq!(d.fake.worktrees.borrow().len(), 2, "no se toca un worktree en uso");
        d.fake.release.notify_one();
        c.until_status(JobStatus::Checkpoint).await;
        assert_eq!(d.fake.runs()[2..4], ["wf1-plan-2", "wf1-work-2"]);
        assert!(d.fake.worktrees.borrow()[2].0, "la primera fase crea el worktree de nuevo");
    });
}

#[test]
fn parallel_branches_do_not_share_worktrees() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let mut spec = d.spec();
        spec.workflow.edges[1].from = "plan".try_into().unwrap();
        let edge = EdgeSpec {
            from: "work".try_into().unwrap(),
            to: "gate".try_into().unwrap(),
            label: String::new(),
        };
        spec.workflow.edges.push(edge);
        c.create(spec).await;
        c.until_status(JobStatus::Checkpoint).await;
        let mut names: Vec<_> =
            d.fake.worktrees.borrow().iter().map(|w| (w.0, w.1.clone())).collect();
        names.sort();
        assert_eq!(names, ["gate", "plan", "verify", "work"].map(|n| (true, n.to_owned())));
    });
}

#[test]
fn hung_git_can_be_cancelled_and_expires() {
    local(async {
        let mut d = Daemon::new(Fake { git_hangs: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.spec()).await;
        c.until_node("plan", NodeStatus::Running).await;
        c.call(cancel()).await.unwrap();
        c.call(retry("plan")).await.unwrap();
        c.until("segundo intento", |wf| node(wf, "plan").attempt == 2).await;
        sleep(GIT_LIMIT).await;
        let wf = c.until_node("plan", NodeStatus::Failed).await;
        assert!(said(node(&wf, "plan").error.as_ref().unwrap()).contains("sin respuesta"));

        c.call(retry("plan")).await.unwrap();
        c.until_node("plan", NodeStatus::Running).await;
        let begin = Instant::now();
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        assert!(begin.elapsed() < Duration::from_secs(3), "apenas retrasa el apagado");
    });
}

#[test]
fn event_flood_is_bounded() {
    local(async {
        let d = Daemon::new(Fake { flood: Cell::new(true), ..holding("plan") }).await;
        let mut c = d.client().await;
        c.create(d.spec()).await;
        c.until("omitidas", |wf| node(wf, "plan").tools() >= 20).await;
        let calls = c.tools("plan").await;
        assert!(calls.iter().all(|c| c.detail.len() < 210 && !c.detail.contains('\x1b')));
        let begin = Instant::now();
        c.job().await;
        assert!(begin.elapsed() < Duration::from_secs(1), "el motor sigue atendiendo");
        sleep(Duration::from_millis(500)).await;
        let Ok(Reply::State { events, .. }) = c.call(Command::Subscribe).await else { panic!() };
        assert!(events.iter().any(|e| e.kind == EventKind::Spawn));
        assert!(events.iter().any(|e| e.notice == Notice::ToolsSkipped));
    });
}

#[test]
fn usage_asked_twice_at_once_is_read_once() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.send(1, Command::Usage { backend: Tool::Codex }).await;
        c.send(2, Command::Usage { backend: Tool::Codex }).await;
        for _ in 0..2 {
            let Ok(Reply::Usage { read }) = c.reply().await.1 else { panic!() };
            assert!(read.at > 0 && read.usage.plan.as_deref() == Some("Plus"));
        }
        assert_eq!(d.fake.usage_reads.get(), 1);
        c.call(Command::Usage { backend: Tool::Codex }).await.unwrap();
        assert_eq!(d.fake.usage_reads.get(), 2);
        let result = c.call(Command::Usage { backend: Tool::Claude }).await;
        assert_eq!(result.unwrap_err(), "sin sesión");
    });
}

#[test]
fn models_are_read_once_unless_they_fail() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.send(1, Command::Models { backend: Tool::Codex }).await;
        c.send(2, Command::Models { backend: Tool::Codex }).await;
        for _ in 0..2 {
            let Ok(Reply::Models { models }) = c.reply().await.1 else { panic!() };
            assert_eq!(models[0].name, "gpt");
        }
        c.call(Command::Models { backend: Tool::Codex }).await.unwrap();
        assert_eq!(d.fake.model_reads.get(), 1);
        for reads in [2, 3] {
            let result = c.call(Command::Models { backend: Tool::Opencode }).await;
            assert_eq!(result.unwrap_err(), "sin sesión");
            assert_eq!(d.fake.model_reads.get(), reads);
        }
    });
}

#[test]
fn backends_are_checked_once_and_github_does_not_block() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.send(1, Command::Backends).await;
        c.send(2, Command::Backends).await;
        for _ in 0..2 {
            let Ok(Reply::Backends { backends }) = c.reply().await.1 else { panic!() };
            assert_eq!(backends[0].problem, Some(Failure::other("sin sesión")));
        }
        c.call(Command::Backends).await.unwrap();
        assert_eq!(d.fake.backend_checks.get(), 1);

        let issue = |repo: PathBuf| Command::ReadIssue { repo, number: 7 };
        let repo = d.dir.path().join("repo");
        let Ok(Reply::Issue { title, body, .. }) = c.call(issue(repo.clone())).await else {
            panic!()
        };
        assert!(title == "Issue 7" && body.len() < 30_000);
        assert!(c.call(issue("relativa".into())).await.is_err());
        d.fake.github_hangs.set(true);
        c.send(8, issue(repo)).await;
        c.send(9, Command::Subscribe).await;
        assert_eq!(c.reply().await.0, 9, "la issue colgada no bloquea");
    });
}

#[test]
fn unreadable_state_does_not_prevent_startup() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        c.create(d.spec()).await;
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        let db = rusqlite::Connection::open(d.dir.path().join("data/stardust.db")).unwrap();
        db.execute("UPDATE runs SET data = '{' WHERE number = 1", []).unwrap();
        drop(db);
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        let mut c = d.client().await;
        let Ok(Reply::State { runs, events, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        let jobs = jobs(runs);
        assert_eq!(jobs.iter().map(|w| w.id.0).collect::<Vec<_>>(), [2]);
        assert!(events.iter().any(|e| told(e).contains("J-01 no se pudo leer")));
        let Ok(Reply::Created { run }) = c.call(Command::Create { spec: d.spec() }).await else {
            panic!()
        };
        assert_eq!(run, JobId(3).into());
    });
}

#[test]
fn discard_waits_for_the_dying_and_forgets_everything() {
    local(async {
        let mut d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("work") }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        a.create(d.spec()).await;
        a.until("herramienta en curso", |wf| !node(wf, "work").steps.is_empty()).await;
        b.job().await;
        let logs = d.dir.path().join("data/logs");
        fs::create_dir_all(&logs).unwrap();
        for name in ["wf1-plan-1.log", "wf1-work-1-r1.log", "wf12-plan-1.log"] {
            fs::write(logs.join(name), "x").unwrap();
        }

        a.send(7, DISCARD).await;
        sleep(Duration::from_millis(50)).await;
        assert!(d.fake.removed.borrow().is_empty(), "el agente aún no ha muerto");
        let wf = b.job().await;
        assert_eq!(node(&wf, "work").error, Some(Problem::Stopped.into()));
        for command in [retry("work"), answer("work", "x"), cancel()] {
            assert!(b.call(command).await.is_err(), "ya no admite órdenes");
        }
        d.fake.release.notify_one();
        assert!(matches!(a.reply().await, (7, Ok(Reply::Done))));

        assert_eq!(traces(&d), Vec::<String>::new());
        assert!(logs.join("wf12-plan-1.log").exists(), "los logs de otro no se tocan");
        assert_eq!(
            *d.fake.removed.borrow(),
            ["stardust/wf-1/plan", "stardust/wf-1/work"],
            "solo lo que llegó a empezar, y antes el dueño del worktree"
        );
        assert!(b.call(retry("work")).await.unwrap_err().contains("no existe"));
        for c in [&a, &b] {
            let gone = |m: &ServerMessage| {
                matches!(m, ServerMessage::RunRemoved { run: RunId::Workflow(WF) })
            };
            assert!(c.seen.iter().any(gone), "se avisa a todos");
        }
        d.fake.hold.borrow_mut().clear();
        d.restart().await;
        let mut c = d.client().await;
        let Ok(Reply::State { runs, .. }) = c.call(Command::Subscribe).await else { panic!() };
        let jobs = jobs(runs);
        assert!(jobs.is_empty());
        let created = c.call(Command::Create { spec: d.spec() }).await;
        let new = matches!(created, Ok(Reply::Created { run: RunId::Workflow(JobId(2)) }));
        assert!(new, "no reutiliza el número: {created:?}");
    });
}

#[test]
fn discard_does_not_interrupt_a_delivery_nor_undo_it() {
    local(async {
        let d = Daemon::new(Fake { slow_delivery: Cell::new(true), ..Fake::default() }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        let commit = a.at_gate(&d).await;
        a.send(7, approve(&commit)).await;
        sleep(Duration::from_millis(50)).await;
        assert!(b.call(DISCARD).await.unwrap_err().contains("entrega"));
        d.fake.release.notify_one();
        assert!(matches!(a.reply().await, (7, Ok(Reply::Done))));
        b.call(DISCARD).await.unwrap();
        assert_eq!(d.fake.merges.borrow().len(), 1);
        assert_eq!(traces(&d), Vec::<String>::new());
        assert!(b.call(DISCARD).await.unwrap_err().contains("no existe"));
    });
}

#[test]
fn discard_without_repository_says_what_is_left() {
    local(async {
        let d = Daemon::new(Fake { repo_missing: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        c.call(DISCARD).await.unwrap();
        assert_eq!(traces(&d), Vec::<String>::new(), "lo del daemon se borra sin git");
        let Ok(Reply::State { runs, events, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        let jobs = jobs(runs);
        assert!(jobs.is_empty());
        let last = events.last().unwrap();
        assert_eq!(last.kind, EventKind::Fault);
        assert!(told(last).contains("stardust/wf-1/gate"), "{}", told(last));
    });
}

#[test]
fn interrupted_discard_is_resumed() {
    local(async {
        let mut d = Daemon::new(Fake { slow_removal: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        c.send(7, DISCARD).await;
        sleep(Duration::from_millis(50)).await;
        let copy = d.dir.path().join("copia");
        fs::create_dir(&copy).unwrap();
        for file in ["stardust.db", "stardust.db-wal"] {
            fs::copy(d.dir.path().join("data").join(file), copy.join(file)).unwrap();
        }
        d.stop.cancel();
        d.fake.slow_removal.set(false);
        d.fake.release.notify_one();
        (&mut d.task).await.unwrap().unwrap();
        assert!(matches!(c.reply().await, (7, Ok(Reply::Done))), "apagar espera a que termine");

        fs::remove_dir_all(d.dir.path().join("data")).unwrap();
        fs::rename(&copy, d.dir.path().join("data")).unwrap();
        fs::create_dir_all(d.dir.path().join("data/worktrees/wf-1/plan")).unwrap();
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        let mut c = d.client().await;
        for _ in 0..200 {
            let state = c.call(Command::Subscribe).await;
            let Ok(Reply::State { runs, .. }) = state else { panic!() };
            if runs.is_empty() {
                return assert_eq!(traces(&d), Vec::<String>::new());
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se reanuda");
    });
}

fn say(session: SessionId, text: &str) -> Command {
    let order = Order::Say { step: Id::chat(), text: text.into(), files: vec![] };
    Command::Order { run: session.into(), order }
}

fn problem(entries: &[Content]) -> String {
    let Some(Content::Problem { failure }) = entries.last() else { panic!("{entries:?}") };
    said(failure)
}

#[tokio::test]
async fn a_session_talks_delivers_and_goes_on() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "Añade la resta\ncon su test").await;
            let (session, entries) = client.turn(id).await;
            let turn = Spent { tokens: Some(7), cost_usd: Some(0.5) };
            assert_eq!(
                (session.title(), session.tokens(), session.cost_usd()),
                ("Añade la resta", turn.tokens, turn.cost_usd)
            );
            assert_eq!(session.status(), Status::Ended(How::Done));
            let text = |text: &str| Content::Agent { text: text.into() };
            assert_eq!((&entries[1], &entries[3]), (&text("Va"), &text("hecho")));
            assert!(matches!(&entries[2], Content::Tool(call) if call.failed() == Some(false)));

            let tree = client.worktree(id).await;
            assert_eq!((tree.base_branch.as_str(), tree.status), ("main", WorktreeStatus::Free));
            let commit = tree.commit().unwrap().to_owned();
            let deliver = |commit: &str, kind| Command::Deliver {
                worktree: tree.id,
                commit: commit.into(),
                kind,
            };
            let stale = client.call(deliver("otro", DeliveryKind::Merge)).await;
            assert!(stale.unwrap_err().contains("revísalos otra vez"));
            client.call(deliver(&commit, DeliveryKind::PullRequest)).await.unwrap();
            let after = client.worktree(id).await;
            assert_eq!(after.commit(), Some(commit.as_str()));
            assert_eq!(after.delivery().unwrap().by.as_deref(), Some("Ana"));
            client.call(deliver(&commit, DeliveryKind::Merge)).await.unwrap();
            let after = client.worktree(id).await;
            assert_eq!((after.commit(), after.deliveries.len()), (None, 2));
            assert_eq!(*daemon.fake.merges.borrow(), [("base".into(), commit)]);

            client.call(say(id, "ahora la división")).await.unwrap();
            client.turn(id).await;
            let said = daemon.fake.said.borrow().clone();
            assert_eq!((said.len(), &said[0].0), (2, &said[1].0));
            client.call(Command::ReadWorktreeDiff { worktree: tree.id }).await.unwrap();
            assert_eq!(daemon.fake.diffs.borrow().last().unwrap().0, "fusionado");
        })
        .await;
}

#[tokio::test]
async fn sessions_go_but_their_changes_stay_until_asked() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "hola").await;
            client.turn(id).await;
            let tree = client.worktree(id).await;
            let archive = |archived| Command::Archive { run: id.into(), archived };
            client.call(archive(true)).await.unwrap();
            while daemon.fake.talking.get() > 0 {
                sleep(Duration::from_millis(5)).await;
            }
            let (session, entries) = client.turn(id).await;
            assert!(session.archived() && entries.len() > 2);
            assert_eq!(client.worktree(id).await.commit(), tree.commit());
            daemon.restart().await;
            let mut client = daemon.client().await;
            assert!(client.turn(id).await.0.archived());
            client.call(say(id, "sigue")).await.unwrap();
            assert!(!client.turn(id).await.0.archived(), "escribir la retoma");

            client.call(delete(id)).await.unwrap();
            assert!(client.sessions().await.is_empty());
            assert_eq!(daemon.fake.talking.get(), 0);
            assert!(tree.path.exists() && daemon.fake.removed.borrow().is_empty());
            let retire = Command::RetireWorktree { worktree: tree.id };
            client.call(retire).await.unwrap();
            assert!(!tree.path.exists());
            assert_eq!(*daemon.fake.retired.borrow(), ["stardust/wt-1"]);
            let left = client.worktrees().await;
            assert_eq!(left[0].status, WorktreeStatus::Retired);

            let place = Place::Worktree { worktree: tree.id };
            let other = client.open_in(place, "retoma esto").await;
            client.turn(other).await;
            assert!(tree.path.exists());
            let from = daemon.fake.worktrees.borrow().last().unwrap().3.clone();
            assert_eq!(Some(from.as_str()), left[0].commit(), "desde su rama");

            client.call(Command::DiscardWorktree { worktree: tree.id }).await.unwrap();
            assert_eq!(*daemon.fake.removed.borrow(), ["stardust/wt-1"]);
            let clean = client.worktree(other).await;
            assert_eq!((clean.status, clean.commit()), (WorktreeStatus::Pending, None));
            client.call(delete(other)).await.unwrap();
            client.until_worktrees("se olvida", |w| w.is_empty()).await;
        })
        .await;
}

#[tokio::test]
async fn several_sessions_share_a_worktree() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let first = client.open(&daemon, "cuelga").await;
            client.until_worktrees("la carpeta", |w| w[0].ready).await;
            let tree = client.worktree(first).await;
            let second = client.open_in(Place::Worktree { worktree: tree.id }, "hola").await;
            client.turn(second).await;
            assert_eq!(client.worktree(second).await.id, tree.id);
            assert_eq!(daemon.fake.commits.get(), 0, "se guarda cuando acabe el último");
            let error = client.call(Command::RetireWorktree { worktree: tree.id }).await;
            assert!(error.unwrap_err().contains("espera a que terminen"));
            let deliver = Command::Deliver {
                worktree: tree.id,
                commit: "c1".into(),
                kind: DeliveryKind::Merge,
            };
            assert!(client.call(deliver).await.unwrap_err().contains("espera a que terminen"));

            client.call(interrupt(first)).await.unwrap();
            assert_eq!(client.turn(first).await.0.status(), Status::Ended(How::Stopped));
            let shared = client.worktree(first).await;
            assert_eq!((shared.status, shared.commit()), (WorktreeStatus::Free, Some("c1")));
            client.call(delete(first)).await.unwrap();
            assert!(tree.path.exists());
        })
        .await;
}

#[tokio::test]
async fn unsaved_changes_and_lost_folders_are_survived() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            daemon.fake.commit_fails.set(true);
            let id = client.open(&daemon, "hola").await;
            let (_, entries) = client.turn(id).await;
            assert!(problem(&entries).contains("no cabe"));
            let tree = client.worktree(id).await;
            assert!(tree.unsaved);
            let retire = || Command::RetireWorktree { worktree: tree.id };
            assert!(client.call(retire()).await.unwrap_err().contains("no cabe"));
            assert!(tree.path.exists());
            client.call(delete(id)).await.unwrap();
            assert!(tree.path.exists(), "borrar la conversación no pierde nada");
            daemon.fake.commit_fails.set(false);

            let id = client.open_in(Place::Worktree { worktree: tree.id }, "sigue").await;
            client.turn(id).await;
            assert!(!client.worktree(id).await.unsaved);
            fs::remove_dir_all(&tree.path).unwrap();
            for _ in 0..200 {
                if client.call(say(id, "y más")).await.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            client.turn(id).await;
            assert!(tree.path.exists());
        })
        .await;
}

#[tokio::test]
async fn pull_requests_are_followed_on_github() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "hola").await;
            client.turn(id).await;
            let tree = client.worktree(id).await;
            let commit = tree.commit().unwrap().to_owned();
            let kind = DeliveryKind::PullRequest;
            client.call(Command::Deliver { worktree: tree.id, commit, kind }).await.unwrap();
            client.call(delete(id)).await.unwrap();
            assert!(client.worktrees().await[0].delivery().is_some(), "aún puede cerrarse");
            daemon.fake.unchanged.set(true);
            daemon.fake.pull_state.set(Some(DeliveryState::Merged));
            daemon.restart().await;
            let mut client = daemon.client().await;
            client.until_worktrees("fusionado, ya no hace falta", |w| w.is_empty()).await;
            assert_eq!(*daemon.fake.removed.borrow(), ["stardust/wt-1"]);
        })
        .await;
}

#[tokio::test]
async fn a_session_survives_stops_crashes_and_restarts() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "cuelga").await;
            while daemon.fake.said.borrow().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
            client.call(interrupt(id)).await.unwrap();
            let (_, entries) = client.turn(id).await;
            assert!(matches!(entries.last(), Some(Content::Note { .. })), "{entries:?}");
            assert!(matches!(&entries[2], Content::Tool(call) if call.failed() == Some(true)));

            client.call(say(id, "muere")).await.unwrap();
            let (session, entries) = client.turn(id).await;
            assert_eq!(problem(&entries), "se ha caído");
            assert_eq!(session.status(), Status::Ended(How::Failed));
            let tree = client.worktree(id).await;
            assert!(tree.commit().is_some(), "guarda lo que dejó a medias");

            client.call(say(id, "cuelga")).await.unwrap();
            while daemon.fake.said.borrow().len() < 3 {
                sleep(Duration::from_millis(5)).await;
            }
            let (first, last) =
                (daemon.fake.said.borrow()[0].clone(), daemon.fake.said.borrow()[2].clone());
            assert!(first.0 != last.0 && last.1 == "cuelga");
            let (resume, history) = daemon.fake.resumed.borrow()[1].clone();
            assert_eq!(resume, Some(first.0.clone()));
            assert!(history.contains("Person: muere"));

            daemon.restart().await;
            assert_eq!(daemon.fake.talking.get(), 0);
            let mut client = daemon.client().await;
            let (session, entries) = client.turn(id).await;
            let talk = client.conversation(id).await;
            let ends: Vec<_> = talk.turns.iter().map(|t| t.ended.unwrap()).collect();
            let stopped = (How::Stopped, Some(0.5));
            assert_eq!((ends[0].outcome, ends[0].cost_usd), stopped);
            assert_eq!((ends.len(), ends[2].outcome), (3, How::Failed));
            assert_eq!(session.cost_usd(), Some(0.5));
            assert!(!problem(&entries).is_empty());
            client.call(say(id, "sigue")).await.unwrap();
            assert_eq!(client.turn(id).await.0.cost_usd(), Some(1.));
            assert_eq!(daemon.fake.resumed.borrow().last().unwrap().0, Some(first.0));

            client.call(delete(id)).await.unwrap();
            daemon.restart().await;
            let mut client = daemon.client().await;
            assert!(client.sessions().await.is_empty());
            assert_eq!(client.open(&daemon, "otra").await, SessionId(2), "no repite el número");
        })
        .await;
}

#[tokio::test]
async fn the_commands_of_each_project_are_remembered_and_only_sent_when_they_change() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            assert!(client.commands().await.is_empty());
            let id = client.open(&daemon, "ofrece /a /b").await;
            client.turn(id).await;
            for text in ["ofrece /a /b", "ofrece /a", "ofrece /a"] {
                client.call(say(id, text)).await.unwrap();
                client.turn(id).await;
            }
            let sent = client.seen.iter().filter_map(|message| match message {
                ServerMessage::Commands { offered } => Some(offered.clone()),
                _ => None,
            });
            let list = |repo: &Path, names: &str| AgentCommands {
                backend: Tool::Claude,
                repo: files::real(repo).unwrap(),
                commands: offered(names),
            };
            let repo = daemon.dir.path().join("repo");
            assert_eq!(sent.collect::<Vec<_>>(), [list(&repo, "/a /b"), list(&repo, "/a")]);

            daemon.restart().await;
            let mut client = daemon.client().await;
            assert_eq!(client.commands().await, [list(&repo, "/a")]);
            let other = daemon.dir.path().join("otro/repo");
            fs::create_dir_all(&other).unwrap();
            let id = client.open_in(Place::Folder { repo: other.clone() }, "ofrece /c").await;
            client.turn(id).await;
            assert_eq!(client.commands().await, [list(&repo, "/a"), list(&other, "/c")]);
            let id = client.open(&daemon, "hola").await;
            client.turn(id).await;
            assert_eq!(*daemon.fake.knew.borrow(), [None, None, Some(offered("/a"))]);
        })
        .await;
}

#[tokio::test]
async fn sessions_need_a_repository_memory_and_a_valid_model() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let open = |repo: PathBuf, model| Command::Open {
                place: Place::Folder { repo },
                base: None,
                new_worktree: true,
                engine: Engine::new(Tool::Codex, model),
                text: "hola".into(),
                files: vec![],
                mode: None,
            };
            let (dir, repo) = (daemon.dir.path().to_owned(), daemon.dir.path().join("repo"));
            let error = client.call(open(dir, None)).await.unwrap_err();
            assert!(error.contains("no existe la rama"), "{error}");
            let error = client.call(open(repo.clone(), Some("--yolo"))).await.unwrap_err();
            assert!(error.contains("modelo no válido"), "{error}");
            daemon.fake.no_memory.set(true);
            let error = client.call(open(repo, None)).await.unwrap_err();
            assert!(error.contains("no hay memoria"), "{error}");
            assert!(client.sessions().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_session_lists_its_subagents_while_they_work() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "delega y cuelga").await;
            let mut listed = vec![];
            for _ in 0..500 {
                let run = client.sessions().await.remove(0);
                let inside = run.steps().iter().filter(|step| step.info.parent.is_some());
                listed = inside.cloned().collect();
                if !listed.is_empty() {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            assert_eq!((listed[0].info.id.as_str(), &listed[0].info.name[..]), ("sub", "revisa"));
            client.call(interrupt(id)).await.unwrap();
            let (session, _) = client.turn(id).await;
            assert_eq!((session.status(), session.steps().len()), (Status::Ended(How::Stopped), 1));
        })
        .await;
}

#[tokio::test]
async fn what_a_subagent_does_is_told_to_who_looks_and_kept() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let (mut client, mut other) = (daemon.client().await, daemon.client().await);
            let id = client.open(&daemon, "delega y cuelga").await;
            other.sessions().await;
            let talk = async |client: &mut Client, of: &str| client.follow(id, of).await.unwrap();
            let mut seen = Transcript::default();
            for _ in 0..500 {
                seen = talk(&mut client, "sub").await;
                if seen.entries.len() == 4 {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
            let person = Content::Person { text: "revisa esto".into(), files: vec![] };
            assert_eq!((&seen.entries[0].content, seen.is_working()), (&person, true));
            assert_eq!(seen.entries[1].content, Content::Agent { text: "Voy".into() });
            let nested = talk(&mut client, "nieta").await;
            let ended = nested.turns[0].ended.unwrap();
            assert_eq!((nested.entries.len(), ended.outcome), (1, How::Failed));
            assert_eq!(talk(&mut client, "nadie").await, Transcript::default());
            let main = client.conversation(id).await;
            assert!(main.entries.iter().all(|e| e.id.as_str() != "s8"));

            talk(&mut client, "sub").await;
            client.call(interrupt(id)).await.unwrap();
            client.turn(id).await;
            other.turn(id).await;
            let told = |client: &Client| {
                let updates = client.seen.iter().filter_map(|message| match message {
                    ServerMessage::Writes { step, writes, .. } if step.as_str() == "sub" => {
                        Some(writes.clone())
                    }
                    _ => None,
                });
                updates.flatten().collect::<Vec<_>>()
            };
            assert_eq!(told(&other), []);
            for write in told(&client).into_iter().rev().take(1) {
                assert!(seen.write(write).unwrap());
            }
            assert_eq!(seen.turns[0].ended.unwrap().outcome, How::Stopped);
            assert_eq!(talk(&mut client, "sub").await, seen);
            let leave = Command::Leave { run: id.into(), step: step("sub") };
            client.call(leave).await.unwrap();

            daemon.restart().await;
            let mut client = daemon.client().await;
            assert_eq!(talk(&mut client, "sub").await, seen);
            client.call(delete(id)).await.unwrap();
            assert!(client.follow(id, "sub").await.is_err());
        })
        .await;
}

#[tokio::test]
async fn attachments_reach_the_agent_and_go_with_the_session() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let at = |name: &str| daemon.dir.path().join(name);
            std::fs::write(at("nota.txt"), "uno").unwrap();
            let engine = Engine::default();
            let place = Place::Folder { repo: at("repo") };
            let open = Command::Open {
                place,
                base: None,
                new_worktree: true,
                engine,
                text: String::new(),
                files: vec![at("nota.txt")],
                mode: None,
            };
            let Ok(Reply::Created { run: RunId::Session(id) }) = client.call(open).await else {
                panic!()
            };
            let (session, entries) = client.turn(id).await;
            assert_eq!(session.title(), "nota.txt");
            let kept = at("data").join("adjuntos").join(id.0.to_string());
            let attached = |entry: &Content| match entry {
                Content::Person { files, .. } => files[0].path.clone(),
                other => panic!("{other:?}"),
            };
            assert_eq!(attached(&entries[0]), kept.join("1").join("nota.txt"));
            let say = |file: &str| {
                let (text, files) = ("mira".into(), vec![at(file)]);
                let order = Order::Say { step: Id::chat(), text, files };
                Command::Order { run: id.into(), order }
            };
            assert!(client.call(say("nada")).await.unwrap_err().contains("nada"));
            client.call(say("nota.txt")).await.unwrap();
            client.turn(id).await;
            let said: Vec<_> =
                daemon.fake.said.borrow().iter().map(|(_, text)| text.clone()).collect();
            let path = |n: u32| kept.join(n.to_string()).join("nota.txt");
            assert!(said[0].ends_with(&format!("- {}\n", path(1).display())), "{said:?}");
            assert!(said[1].starts_with("mira\n\n") && path(2).exists(), "{said:?}");
            client.call(delete(id)).await.unwrap();
            assert!(!kept.exists());
        })
        .await;
}

#[tokio::test]
async fn a_session_changes_its_model_and_title() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "cuelga").await;
            let engine = |model| Engine::new(Tool::Claude, Some(model)).with_effort(Some("high"));
            let set = |engine| Command::SetEngine { run: id.into(), step: Id::chat(), engine };
            while daemon.fake.said.borrow().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
            client.call(set(engine("nuevo"))).await.unwrap();
            client.call(interrupt(id)).await.unwrap();
            assert_eq!(chat(&client.turn(id).await.0).info.engine, Some(engine("nuevo")));
            for (wrong, why) in [
                (Engine::new(Tool::Codex, None), "no se puede cambiar"),
                (engine("--yolo"), "modelo no válido"),
            ] {
                let error = client.call(set(wrong)).await.unwrap_err();
                assert!(error.contains(why), "{error}");
            }
            client.call(say(id, "sigue")).await.unwrap();
            client.turn(id).await;
            assert_eq!(*daemon.fake.chosen.borrow(), [None, Some("nuevo".into())]);
            assert_eq!(daemon.fake.resumed.borrow().len(), 1, "el agente es el mismo");

            let rename = |title: &str| Command::Rename { run: id.into(), title: title.into() };
            assert!(client.call(rename(" \n")).await.unwrap_err().contains("vacío"));
            client.call(rename(" Otro título\nmás")).await.unwrap();
            client.call(set(engine("malo"))).await.unwrap();
            daemon.restart().await;
            let mut client = daemon.client().await;
            let session = client.turn(id).await.0;
            let used = |run: &Run| chat(run).info.engine.clone().unwrap();
            let done = Status::Ended(How::Done);
            assert_eq!((session.title(), used(&session)), ("Otro título", engine("malo")));

            client.call(say(id, "y ahora")).await.unwrap();
            let (session, entries) = client.turn(id).await;
            assert_eq!((session.status(), used(&session)), (done, engine("nuevo")));
            let refused = Notice::ModelRefused { refused: engine("malo"), kept: engine("nuevo") };
            assert!(entries.contains(&Content::Note { notice: refused }), "{entries:?}");
            assert_eq!(daemon.fake.said.borrow().last().unwrap().1, "y ahora");
        })
        .await;
}

#[tokio::test]
async fn a_project_groups_sessions_and_outlives_them() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let repo = daemon.dir.path().join("repo");
            let create = |name: &str, repo: &Path| Command::CreateProject {
                name: name.into(),
                repo: repo.into(),
            };
            let error = client.call(create(" ", &repo)).await.unwrap_err();
            assert!(error.contains("entre 1 y"), "{error}");
            assert!(client.call(create("Pagos", daemon.dir.path())).await.is_err());
            let created = client.call(create("Pagos", &repo)).await;
            let Ok(Reply::ProjectCreated { project }) = created else { panic!("{created:?}") };
            let error = client.call(create("Otro", &repo)).await.unwrap_err();
            assert!(error.contains("«Pagos»"), "{error}");
            let defaults = ProjectDefaults {
                setup: "pnpm install".into(),
                check: "pnpm check".into(),
                start: "pnpm dev".into(),
                engine: Some(Engine::new(Tool::Codex, None)),
                security: Some(SecurityDefault::UpTo(2)),
                permission_mode: None,
            };
            let bad = ProjectDefaults { check: "a\u{202e}b".into(), ..defaults.clone() };
            let name = "Cobros".into();
            assert!(
                client.call(Command::UpdateProject { project, name, defaults: bad }).await.is_err()
            );
            let rename = Command::UpdateProject {
                project,
                name: "Cobros".into(),
                defaults: defaults.clone(),
            };
            client.call(rename).await.unwrap();

            let inside = client.open_in(Place::Project { project }, "hola").await;
            let alone = client.open(&daemon, "hola").await;
            client.turn(inside).await;
            client.turn(alone).await;
            for id in [inside, alone] {
                assert!(client.projects().await[0].owns(&client.worktree(id).await.repo));
            }

            daemon.restart().await;
            let mut client = daemon.client().await;
            let projects = client.projects().await;
            assert_eq!(projects[0].defaults, defaults);
            assert_eq!((projects.len(), projects[0].name.as_str()), (1, "Cobros"));

            client.call(Command::RemoveProject { project }).await.unwrap();
            assert!(repo.exists());
            assert_eq!(client.sessions().await.len(), 2);
            let gone = Command::UpdateProject {
                project,
                name: "x".into(),
                defaults: ProjectDefaults::default(),
            };
            assert!(client.call(gone).await.is_err());
            daemon.restart().await;
            let mut client = daemon.client().await;
            assert_eq!(client.sessions().await.len(), 2);
            let again = client.call(create("Pagos", &repo)).await;
            let Ok(Reply::ProjectCreated { project: next }) = again else { panic!("{again:?}") };
            assert_ne!(next, project, "no repite el número");
        })
        .await;
}

#[tokio::test]
async fn a_cloned_repository_becomes_a_project() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let clone = |source: &str, dest: &str| Command::CloneProject {
                name: "Pagos".into(),
                source: source.into(),
                dest: daemon.dir.path().join(dest),
            };
            for bad in ["https://gitlab.com/ana/x", "--upload-pack=x/y", ""] {
                assert!(client.call(clone(bad, "a/repo")).await.is_err(), "{bad}");
            }
            assert!(daemon.fake.cloned.borrow().is_empty());
            client.sessions().await;
            let created = client.call(clone("ana/x", "a/repo")).await;
            let Ok(Reply::ProjectCreated { project }) = created else { panic!("{created:?}") };
            assert_eq!(*daemon.fake.cloned.borrow(), ["https://github.com/ana/x.git"]);
            let told = |m: &ServerMessage| {
                matches!(m, ServerMessage::Cloning { percent: 40, dest, .. } if dest.ends_with("a/repo"))
            };
            assert!(client.seen.iter().any(told));
            let known = |m: &ServerMessage| {
                matches!(m, ServerMessage::Project { project: p } if p.id == project)
            };
            assert!(client.seen.iter().any(known));
            let error = client.call(clone("ana/x", "a/repo")).await.unwrap_err();
            assert!(error.contains("«Pagos»"), "{error}");
            assert_eq!(daemon.fake.cloned.borrow().len(), 1);
            let error = client.call(clone("ana/x", "sin-rama")).await.unwrap_err();
            assert!(error.contains("se ha clonado en") && error.contains("no existe la rama"));
            assert!(daemon.dir.path().join("sin-rama").exists());
        })
        .await;
}

#[tokio::test]
async fn a_clone_does_not_block_and_can_be_cancelled() {
    LocalSet::new()
        .run_until(async {
            let mut daemon = Daemon::new(Fake::default()).await;
            daemon.fake.github_hangs.set(true);
            let mut client = daemon.client().await;
            let dest = daemon.dir.path().join("a/repo");
            let clone = Command::CloneProject {
                name: "Pagos".into(),
                source: "ana/x".into(),
                dest: dest.clone(),
            };
            let cancel = Command::CancelClone { dest };
            assert!(client.call(cancel.clone()).await.is_err());
            client.send(7, clone.clone()).await;
            let error = client.call(clone.clone()).await.unwrap_err();
            assert!(error.contains("ya se está clonando"), "{error}");
            client.send(8, cancel).await;
            let mut replies = [client.reply().await, client.reply().await];
            replies.sort_by_key(|(id, _)| *id);
            assert_eq!(replies[0].1.as_ref().unwrap_err(), "clonación cancelada");
            assert!(replies[1].1.is_ok());

            client.send(9, clone).await;
            while daemon.fake.cloned.borrow().len() < 2 {
                sleep(Duration::from_millis(5)).await;
            }
            timeout(Duration::from_secs(5), daemon.restart()).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_session_can_start_from_another_branch() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let old = daemon.dir.path().join("data/worktrees/wt-1");
            fs::create_dir_all(&old).unwrap();
            let mut client = daemon.client().await;
            let place = Place::Folder { repo: daemon.dir.path().join("repo") };
            let list = client.call(Command::Branches { place: place.clone() }).await;
            let Ok(Reply::Branches { current, branches }) = list else { panic!("{list:?}") };
            assert_eq!((current.as_deref(), branches.len()), (Some("main"), 1));
            let open = |base: &str| Command::Open {
                place: place.clone(),
                base: Some(base.into()),
                new_worktree: true,
                engine: Engine::default(),
                text: "hola".into(),
                files: vec![],
                mode: None,
            };
            let error = client.call(open("stardust/wt-1")).await.unwrap_err();
            assert!(error.contains("rama de trabajo"), "{error}");
            let Ok(Reply::Created { run: RunId::Session(session) }) =
                client.call(open("otra")).await
            else {
                panic!()
            };
            client.turn(session).await;
            let tree = client.worktree(session).await;
            assert_eq!((tree.id, tree.base_branch.as_str()), (WorktreeId(2), "otra"));
            assert_eq!(tree.branch, "stardust/wt-2");
            assert!(tree.path.exists() && old.exists(), "no pisa la anterior");
        })
        .await;
}

#[tokio::test]
async fn sessions_share_memory() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            daemon.fake.memory_mb.set(1024 + 700 + 350);
            let mut client = daemon.client().await;
            let first = client.open(&daemon, "cuelga").await;
            let open = || Command::Open {
                place: Place::Folder { repo: daemon.dir.path().join("repo") },
                base: None,
                new_worktree: true,
                engine: Engine::default(),
                text: "hola".into(),
                files: vec![],
                mode: None,
            };
            let error = client.call(open()).await.unwrap_err();
            assert!(error.contains("no hay memoria"), "{error}");
            daemon.fake.memory_mb.set(0);
            client.call(interrupt(first)).await.unwrap();
            client.turn(first).await;
            client.call(say(first, "sigue")).await.unwrap();
            client.turn(first).await;
            assert_eq!(client.sessions().await.len(), 1);
        })
        .await;
}

const LONG: u32 = 9;

fn worked(id: u32, spec: JobSpec) -> Record {
    let mut job = Job::new(JobId(id), spec, 0).unwrap();
    let names: Vec<_> = job.nodes.iter().map(|n| n.spec.id.clone()).collect();
    for name in names {
        let attempt = job.start(&name, 1).unwrap();
        let node = job.running_mut(&name, attempt).unwrap();
        node.log_lines = 3;
        for n in 0..300u64 {
            let kind = if n % 5 == 0 { ToolKind::Subagent } else { ToolKind::Read };
            let detail = format!("{n} {}", "é".repeat(95));
            let tool = ToolCall {
                kind,
                tool: "Read".into(),
                detail,
                started_at: Some(n),
                ..Default::default()
            };
            let step = format!("{name}:{n}");
            node.begin(step.clone(), tool);
            node.end(&step, ToolEnd::new(Some(n + 1), false));
        }
        let summary = "resumen ".repeat(250);
        job.finish(&name, attempt, "c".repeat(40), DiffStat::default(), summary, 400).unwrap();
    }
    Record {
        job,
        base: Some("b".into()),
        node_bases: Default::default(),
        logs: Default::default(),
        asked: Default::default(),
        discarding: false,
        delivered: None,
        resumed: Default::default(),
    }
}

fn talked(id: u32, worktree: WorktreeId, answers: usize) -> SessionRecord {
    let title = format!("Sesión {id}");
    let mut record = SessionRecord::new(SessionId(id), title, worktree, Engine::default(), 0);
    record.start(1);
    let start = record.transcript().starting(1);
    record.write(start);
    for _ in 0..answers {
        let text = Content::Agent { text: "\u{1}".repeat(60_000) };
        let write = record.transcript().adding(text);
        record.write(write);
    }
    let end = record.transcript().finishing(How::Done, None, 2).unwrap();
    record.write(end);
    record
}

#[tokio::test]
async fn a_hundred_long_runs_fit_in_every_message() {
    LocalSet::new()
        .run_until(async {
            let mut d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            c.open(&d, "hola").await;
            let tree = c.worktrees().await.remove(0);
            d.stop.cancel();
            (&mut d.task).await.unwrap().unwrap();
            {
                let (mut store, _) = Store::open(&d.dir.path().join("data"), 10).unwrap();
                let answers = |id| if id == LONG { 10 } else { 1 };
                let records: Vec<_> = (1..=100).map(|id| worked(id, d.spec())).collect();
                store.save(records.iter(), &[], &[]).unwrap();
                let sessions: Vec<_> =
                    (2..=100).map(|id| talked(id, tree.id, answers(id))).collect();
                store
                    .save_sessions((sessions.iter(), [].into_iter(), [].into_iter()), (&[], &[]))
                    .unwrap();
            }
            (d.stop, d.task) = start(d.dir.path(), &d.fake);
            let mut c = d.client().await;
            let size = |reply: &Reply| serde_json::to_vec(reply).unwrap().len();

            let state = c.call(Command::Subscribe).await.unwrap();
            let whole = size(&state);
            let sent = serde_json::to_string(&state).unwrap();
            assert!(["\"jobs\":", "\"sessions\":"].iter().all(|old| !sent.contains(old)));
            let Reply::State { runs, .. } = state else { panic!() };
            assert_eq!(runs.iter().filter(|o| o.plan.is_some()).count(), 100);
            assert_eq!(runs.len(), 200, "ninguna se queda fuera");
            let one = runs.iter().map(|o| serde_json::to_vec(o).unwrap().len()).max().unwrap();

            let follow =
                |run: RunId, step: &str| Command::Follow { run, step: step.try_into().unwrap() };
            let talk = size(&c.call(follow(SessionId(LONG).into(), "chat")).await.unwrap());
            let tools = size(&c.call(follow(JobId(LONG).into(), "plan")).await.unwrap());

            d.fake.huge_log.set(true);
            let (run, step) = (JobId(LONG).into(), step("plan"));
            let log =
                size(&c.call(Command::ReadLog { run, step, start: 0, count: 3 }).await.unwrap());
            c.call(say(SessionId(LONG), "enorme")).await.unwrap();
            c.turn(SessionId(LONG)).await;
            let writes = c.seen.iter().filter(|m| matches!(m, ServerMessage::Writes { .. }));
            let writes = writes.map(|m| serde_json::to_vec(m).unwrap().len()).max().unwrap();
            let (largest, limit) = (c.largest, protocol::MAX_LINE_BYTES);
            println!(
                "estado {whole}, ejecución {one}, conversación {talk}, herramientas {tools}, \
                 log {log}, cambios {writes}; el mayor {largest} de {limit}"
            );
            assert!(talk > 2_000_000 && tools > 50_000, "es una prueba de verdad");
            assert!(largest >= whole.max(talk).max(log) && largest < limit);
        })
        .await;
}

#[tokio::test]
async fn a_huge_answer_disconnects_nobody() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut watcher = daemon.client().await;
            watcher.sessions().await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "enorme").await;
            let mut seen = watcher.follow(id, "chat").await.unwrap();
            let done = Status::Ended(How::Done);
            let mut ended = false;
            for message in std::mem::take(&mut watcher.seen) {
                match message {
                    ServerMessage::Writes { .. } => panic!("nadie seguía la conversación"),
                    ServerMessage::Run(Outline { run, .. }) => ended |= run.status() == done,
                    _ => {}
                }
            }
            while !ended {
                match watcher.receive().await.expect("sigue conectado") {
                    ServerMessage::Writes { writes, .. } => {
                        for write in writes {
                            seen.write(write).unwrap();
                        }
                    }
                    ServerMessage::Run(Outline { run, .. }) => ended = run.status() == done,
                    _ => {}
                }
            }
            let (_, entries) = client.turn(id).await;
            assert!(seen.first > 0 && entries.len() > 3);
            assert!(seen.entries.into_iter().map(|entry| entry.content).eq(entries));
        })
        .await;
}

#[tokio::test]
async fn sessions_work_in_the_users_folder_unless_asked() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let repo = daemon.dir.path().join("repo");
            let open_at = |repo: PathBuf, base: Option<&str>, text: &str| Command::Open {
                place: Place::Folder { repo },
                base: base.map(Into::into),
                new_worktree: false,
                engine: Engine::default(),
                text: text.into(),
                files: vec![],
                mode: None,
            };
            let open = |base: Option<&str>, text: &str| open_at(repo.clone(), base, text);
            let Ok(Reply::Created { run: RunId::Session(session) }) =
                client.call(open(None, "hola")).await
            else {
                panic!()
            };
            client.turn(session).await;
            let tree = client.worktree(session).await;
            assert!(tree.in_place && tree.path.ends_with("repo"));
            assert_eq!((tree.branch.as_str(), tree.commit()), ("main", Some("visto1")));
            assert_eq!((daemon.fake.commits.get(), daemon.fake.worktrees.borrow().len()), (0, 0));
            let trees = daemon.fake.placed.borrow()[0].clone().unwrap();
            assert!(trees.starts_with(daemon.dir.path().join("data/worktrees/agentes")));

            let (worktree, commit) = (tree.id, "visto1".into());
            for command in [
                Command::Deliver { worktree, commit, kind: DeliveryKind::Merge },
                Command::RetireWorktree { worktree },
                Command::DiscardWorktree { worktree },
            ] {
                let error = client.call(command).await.unwrap_err();
                assert!(error.contains("tu carpeta"), "{error}");
            }

            let Ok(Reply::Created { run: RunId::Session(other) }) =
                client.call(open(None, "cuelga")).await
            else {
                panic!()
            };
            assert_eq!(client.worktree(other).await.id, worktree, "misma carpeta");
            let inside = repo.join("dentro");
            fs::create_dir(&inside).unwrap();
            let mut same = vec![repo.clone(), inside];
            #[cfg(unix)]
            {
                let link = daemon.dir.path().join("enlace");
                std::os::unix::fs::symlink(&repo, &link).unwrap();
                same.push(link);
            }
            for folder in same {
                let opened = client.call(open_at(folder.clone(), Some("otra"), "hola")).await;
                let error = opened.expect_err(&folder.display().to_string());
                assert!(error.contains("agentes"), "{error}");
            }
            client.call(interrupt(other)).await.unwrap();
            client.turn(other).await;

            for session in [session, other] {
                client.call(delete(session)).await.unwrap();
            }
            client.until_worktrees("la olvida", |all| all.is_empty()).await;
            assert!(repo.exists(), "la carpeta del usuario no se toca");
        })
        .await;
}
