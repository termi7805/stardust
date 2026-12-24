//! Pruebas del daemon completo, por su socket real y con git y procesos simulados.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    future::{Future, pending},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Result, bail, ensure};
use stardust_core::{
    Access, AttentionKind, Backend as Tool, Conversation, Delivery, DiffStat, EdgeSpec, Engine,
    Engines, Entry, EventKind, FixLoop, GithubRepo, Job, Node, NodeKind, NodeSpec, NodeStatus,
    Place, Role, Session, SessionId, SessionStatus, Workflow, WorkflowId, WorkflowSpec,
    WorkflowStatus,
    protocol::{
        self, BackendInfo, Branch, CloneStage, Command, ModelInfo, Reply, Request, ServerMessage,
    },
};
use stardust_runtime::{
    git::{Committed, Worktree},
    github::{Issue, PullRequest},
    run::{self, Outcome, RunEvent, RunRequest},
    session::{Input, SessionEvent, SessionRequest},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{Notify, mpsc},
    task::{JoinHandle, LocalSet, spawn_local},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backend::{Backend, Memory, Target},
    config::Config,
    server::read_line,
};

const WF: WorkflowId = WorkflowId(1);
const GIT_LIMIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Fake {
    commits: Cell<u32>,
    /// Ejecuciones que esperan a `release` o a que las cancelen: un nodo, o «f1» para la
    /// primera corrección.
    hold: RefCell<HashSet<String>>,
    /// Lo cancelado tarda en morir y aun así dice haber terminado bien.
    stubborn: Cell<bool>,
    release: Notify,
    prompts: RefCell<Vec<(String, String)>>,
    engines: RefCell<Vec<(String, Engine)>>,
    /// Orden de creación y traspaso de worktrees: (creado, nombre, rama, partida).
    worktrees: RefCell<Vec<(bool, String, String, String)>>,
    busy: RefCell<HashSet<PathBuf>>,
    commands_fail: Cell<u32>,
    commands_error: Cell<bool>,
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
    /// La memoria libre, que no baja aunque se lancen agentes.
    memory_mb: Cell<u64>,
    cleanups: Cell<u32>,
    backend_checks: Cell<u32>,
    model_reads: Cell<u32>,
    github_hangs: Cell<bool>,
    cloned: RefCell<Vec<String>>,
    /// Lo que ha recibido cada agente de una sesión.
    said: RefCell<Vec<(String, String)>>,
    /// Con qué arranca cada agente: identificador y lo hablado.
    resumed: RefCell<Vec<(Option<String>, String)>>,
    talking: Cell<u32>,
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
        // Los ids se repiten en cada ejecución, como puede ocurrir de verdad.
        events.send(step("s1", "ls\x1b[2J")).await?;
        events.send(RunEvent::Usage { tokens: 10, cost_usd: 0.5 }).await?;
        let lines = vec![format!("salida de {}", request.name); 3];
        self.logs.borrow_mut().insert(request.log_path.clone(), lines);
        events.send(RunEvent::LogLines(3)).await?;
        if self.flood.get() {
            for i in 0..50_000 {
                events.send(step(&i.to_string(), &"x".repeat(10_000))).await?;
            }
        }

        // «wf1-gate-2-f1»: nodo «gate», intento 2, corrección 1.
        let (rest, last) = request.name.rsplit_once('-').unwrap();
        let fixing = last.starts_with('f');
        let rest =
            if last.starts_with(['f', 'r']) { rest.rsplit_once('-').unwrap().0 } else { rest };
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
        if let run::Job::Command { .. } = request.job {
            if self.commands_error.get() {
                bail!("tiempo máximo agotado");
            }
            if self.commands_fail.get() > 0 {
                self.commands_fail.set(self.commands_fail.get() - 1);
                return Ok(Outcome::Failed { code: 1, tail: "1 test falla".into() });
            }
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
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        let prompt = match &request.job {
            run::Job::Agent { prompt, engine, .. } => {
                self.engines.borrow_mut().push((request.name.clone(), engine.clone()));
                prompt.clone()
            }
            run::Job::Command { run } => run.clone(),
        };
        self.prompts.borrow_mut().push((request.name.clone(), prompt));
        let free = self.busy.borrow_mut().insert(request.worktree.clone());
        assert!(free, "dos nodos a la vez en el mismo worktree");
        let result = self.work(&request, &events, &cancel).await;
        self.busy.borrow_mut().remove(&request.worktree);
        result
    }

    fn current_branch(&self, repo: &Path) -> Result<String> {
        Ok(if repo.ends_with("repo") { "main" } else { "missing" }.into())
    }

    /// Contesta a cada mensaje. Con «cuelga» espera a que lo paren y con «muere» se cae.
    async fn converse(
        &self,
        request: SessionRequest,
        mut inputs: mpsc::Receiver<Input>,
        events: mpsc::Sender<SessionEvent>,
        cancel: CancellationToken,
    ) -> Result<()> {
        self.talking.set(self.talking.get() + 1);
        self.resumed.borrow_mut().push((request.resume.clone(), request.history.clone()));
        std::fs::create_dir_all(&request.state)?;
        let talk = async {
            if request.resume.is_none() {
                events.send(SessionEvent::Started { id: request.name.clone() }).await?;
            }
            while let Some(input) = inputs.recv().await {
                let Input::Message(text) = input else { continue };
                self.said.borrow_mut().push((request.name.clone(), text.clone()));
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
                let mut error = None;
                if text.ends_with("cuelga") {
                    while !matches!(inputs.recv().await, Some(Input::Interrupt) | None) {}
                    error = Some("interrumpido".to_owned());
                } else {
                    let id = "s1".to_owned();
                    events.send(SessionEvent::StepEnded { id, failed: false }).await?;
                    events.send(SessionEvent::Text("hecho".into())).await?;
                }
                events.send(SessionEvent::TurnEnded { cost_usd: 0.5, error }).await?;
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

    async fn commit(&self, _: &Target, _: &Worktree, _: &str) -> Result<Committed> {
        self.commits.set(self.commits.get() + 1);
        let diff = DiffStat { files: 1, added: 2, removed: 0 };
        Ok(Committed { commit: format!("c{}", self.commits.get()), diff })
    }

    async fn diff_stat(&self, _: &Target, _: &str, _: &str) -> Result<DiffStat> {
        Ok(DiffStat { files: 1, added: 2, removed: 0 })
    }

    async fn diff(&self, _: &Target, a: &str, b: &str, max: usize) -> Result<(String, bool)> {
        self.diffs.borrow_mut().push((a.into(), b.into()));
        // El peor caso al escapar en JSON.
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
        Ok(vec![ModelInfo {
            name: "gpt".into(),
            label: "GPT".into(),
            older: false,
            access: Access::Unknown,
        }])
    }

    async fn branches(&self, _: &Path) -> Result<Vec<Branch>> {
        Ok(vec![Branch { name: "otra".into(), worktree: None }])
    }

    async fn backends(&self) -> Vec<BackendInfo> {
        self.backend_checks.set(self.backend_checks.get() + 1);
        sleep(Duration::from_millis(50)).await;
        vec![BackendInfo {
            backend: Tool::Codex,
            problem: Some("sin sesión".into()),
            session_problem: None,
        }]
    }

    async fn read_issue(&self, _: &Path, number: u64) -> Result<Issue> {
        if self.github_hangs.get() {
            pending::<()>().await;
        }
        Ok(Issue { title: format!("Issue {number}"), body: "x".repeat(100_000), url: "u".into() })
    }

    /// Deja un repositorio usable solo si el destino se llama «repo». Con `github_hangs` espera a
    /// que la cancelen.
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
        fs::set_permissions(dir.path().join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(dir.path().join("repo")).unwrap();
        let fake = Rc::new(fake);
        let (stop, task) = start(dir.path(), &fake);
        Self { dir, fake, stop, task }
    }

    fn socket(&self) -> PathBuf {
        protocol::socket_path(&self.dir.path().join("run"))
    }

    /// plan (solo lectura) → work → verify → gate.
    fn spec(&self) -> WorkflowSpec {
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
        };
        let edge = |from: &str, to: &str| EdgeSpec {
            from: from.try_into().unwrap(),
            to: to.try_into().unwrap(),
            label: String::new(),
        };
        WorkflowSpec {
            name: "Demo".into(),
            repo: self.dir.path().join("repo"),
            base_branch: "main".into(),
            delivery: Delivery::Merge,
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
        }
    }

    /// Con «verify» capaz de corregir.
    fn fixing(&self, max_attempts: u8) -> WorkflowSpec {
        let mut spec = self.spec();
        let engine = Engine::new(Tool::Codex, Some("m"));
        spec.nodes[2].kind = NodeKind::Command {
            run: "cargo test".into(),
            fix: Some(FixLoop { max_attempts, engine }),
        };
        spec
    }

    fn job(&self, delivery: Delivery) -> WorkflowSpec {
        Job {
            name: "Añade el login".into(),
            repo: self.dir.path().join("repo"),
            base_branch: "main".into(),
            task: "LA TAREA".into(),
            setup: "pnpm install".into(),
            check: "pnpm check".into(),
            engines: Engines::recommended(),
            delivery,
        }
        .spec()
    }

    async fn client(&self) -> Client {
        for _ in 0..200 {
            if let Ok(stream) = UnixStream::connect(self.socket()).await {
                let (read, writer) = stream.into_split();
                let mut client = Client { reader: BufReader::new(read), writer, seen: vec![] };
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

struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    seen: Vec<ServerMessage>,
}

impl Client {
    async fn receive(&mut self) -> Option<ServerMessage> {
        let line = timeout(Duration::from_secs(10), read_line(&mut self.reader)).await;
        let line = line.expect("el daemon no contesta").ok()??;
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
                ServerMessage::Reply { id, result } => return (id, result),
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
        match self.call(Command::OpenSession { place, base: None, engine, text: text.into() }).await
        {
            Ok(Reply::SessionOpened { session }) => session,
            other => panic!("{other:?}"),
        }
    }

    async fn sessions(&mut self) -> Vec<Session> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { sessions, .. }) => sessions,
            other => panic!("{other:?}"),
        }
    }

    /// Espera a que le toque a la persona y devuelve la sesión y su conversación.
    async fn turn(&mut self, id: SessionId) -> (Session, Vec<Entry>) {
        for _ in 0..500 {
            let session = self.sessions().await.into_iter().find(|s| s.id == id).unwrap();
            if session.status == SessionStatus::Waiting {
                let command = Command::ReadConversation { session: id };
                let Ok(Reply::Conversation { conversation }) = self.call(command).await else {
                    panic!()
                };
                return (session, conversation.entries.into());
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("el turno no acaba");
    }

    async fn workflow(&mut self) -> Workflow {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { workflows, .. }) => workflows.into_iter().find(|w| w.id == WF),
            other => panic!("{other:?}"),
        }
        .expect("falta el workflow")
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Workflow) -> bool) -> Workflow {
        for _ in 0..500 {
            let wf = self.workflow().await;
            if done(&wf) {
                return wf;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se alcanza: {what}\n{:#?}", self.workflow().await);
    }

    async fn until_status(&mut self, status: WorkflowStatus) -> Workflow {
        self.until(&format!("{status:?}"), |wf| wf.status() == status).await
    }

    async fn until_node(&mut self, id: &str, status: NodeStatus) -> Workflow {
        self.until(&format!("{id} {status:?}"), |wf| node(wf, id).status == status).await
    }

    /// Crea el workflow estándar y espera a que pida aprobación.
    async fn at_gate(&mut self, daemon: &Daemon) -> String {
        self.create(daemon.spec()).await;
        let wf = self.until_status(WorkflowStatus::Checkpoint).await;
        node(&wf, "gate").commit.clone().unwrap()
    }

    async fn create(&mut self, spec: WorkflowSpec) {
        self.call(Command::Create { spec }).await.unwrap();
    }

    async fn log(&mut self, node: &str) -> Vec<String> {
        let (mut node, mut all) = (node.try_into().unwrap(), vec![]);
        loop {
            // De dos en dos, para cruzar las uniones entre ficheros.
            let start = all.len() as u64;
            let read = Command::ReadLog { workflow: WF, node, start, count: 2 };
            let Ok(Reply::Log { lines, total, .. }) = self.call(read.clone()).await else {
                panic!()
            };
            if lines.is_empty() {
                assert_eq!(total, start);
                return all;
            }
            all.extend(lines);
            let Command::ReadLog { node: n, .. } = read else { unreachable!() };
            node = n;
        }
    }
}

fn node<'a>(wf: &'a Workflow, id: &str) -> &'a Node {
    wf.node(&id.try_into().unwrap()).unwrap()
}

fn answer(id: &str, text: &str) -> Command {
    Command::Answer { workflow: WF, node: id.try_into().unwrap(), text: text.into() }
}

fn approve(commit: &str) -> Command {
    Command::Approve { workflow: WF, node: "gate".try_into().unwrap(), commit: commit.into() }
}

fn retry(id: &str) -> Command {
    Command::Retry { workflow: WF, node: id.try_into().unwrap() }
}

fn local(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    LocalSet::new().block_on(&runtime, test);
}

const DISCARD: Command = Command::Discard { workflow: WF };

/// Ficheros del daemon que mencionan el workflow 1.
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
        assert!(work.contains("resumen de plan") && work.contains("no fiables"));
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
            let node = id.try_into().unwrap();
            let diff = c.call(Command::ReadDiff { workflow: WF, node }).await;
            assert!(matches!(diff, Ok(Reply::Diff { truncated: true, .. })));
        }
        let expected = [("base".into(), "c2".into()), ("base".into(), "c1".into())];
        assert_eq!(*d.fake.diffs.borrow(), expected);

        c.call(approve("c2")).await.unwrap();
        let wf = c.until_status(WorkflowStatus::Completed).await;
        assert_eq!(wf.delivered.as_deref(), Some("fusionado"));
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
        let wf = c.until_status(WorkflowStatus::Checkpoint).await;
        assert_ne!(node(&wf, "gate").commit.as_ref(), Some(&old));
        assert!(c.call(approve(&old)).await.unwrap_err().contains("ha cambiado"));
        assert!(d.fake.merges.borrow().is_empty());
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Checkpoint);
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
        // Durante la fusión nada puede cambiar lo que se está aprobando.
        assert!(b.call(retry("work")).await.is_err());
        assert!(b.call(Command::Cancel { workflow: WF }).await.is_err());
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
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Checkpoint);
        assert!(d.fake.removed.borrow().is_empty());
        d.fake.delivery_error.set(false);
        c.call(approve(&commit)).await.unwrap();
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Completed);
    });
}

#[test]
fn rejection_reaches_the_retried_worker() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        let gate = || "gate".try_into().unwrap();
        let long = Command::Reject { workflow: WF, node: gate(), reason: "x".repeat(5000) };
        assert!(c.call(long).await.is_err());
        let reason = "falta un test".into();
        c.call(Command::Reject { workflow: WF, node: gate(), reason }).await.unwrap();
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Fault);
        let text = "usa tabs".into();
        let work = "work".try_into().unwrap();
        c.call(Command::Directive { workflow: WF, node: work, text }).await.unwrap();
        c.call(retry("work")).await.unwrap();
        let wf = c.until_status(WorkflowStatus::Checkpoint).await;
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
        c.call(Command::Cancel { workflow: WF }).await.unwrap();
        let wf = c.workflow().await;
        assert_eq!(node(&wf, "work").error.as_deref(), Some("detenido por ti"));
        assert!(
            c.call(Command::Cancel { workflow: WF }).await.is_err(),
            "ya no hay nada en marcha"
        );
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
        c.call(Command::Cancel { workflow: WF }).await.unwrap();
        c.call(retry("plan")).await.unwrap();
        sleep(Duration::from_millis(50)).await;
        let wf = c.workflow().await;
        assert_eq!(node(&wf, "plan").status, NodeStatus::Queued, "el intento 1 aún vive");
        assert!(node(&wf, "plan").steps.is_empty(), "ignora el progreso tardío");
        assert_eq!(d.fake.prompts.borrow().len(), 1);

        d.fake.release.notify_one();
        let wf = c.until_node("plan", NodeStatus::Running).await;
        assert_eq!((node(&wf, "plan").attempt, &node(&wf, "plan").commit), (2, &None));
        c.until("segundo intento", |_| d.fake.prompts.borrow().len() == 2).await;
        d.fake.release.notify_one();
        c.until_status(WorkflowStatus::Checkpoint).await;
    });
}

#[test]
fn restart_recovers_state() {
    local(async {
        let mut d = Daemon::new(holding("work")).await;
        let mut c = d.client().await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        c.until_node("work", NodeStatus::Running).await;
        c.call(Command::SetRunning { running: false }).await.unwrap();
        d.restart().await;

        let mut c = d.client().await;
        let Ok(Reply::State { workflows, events, system, .. }) = c.call(Command::Subscribe).await
        else {
            panic!()
        };
        assert!(!system.running, "la pausa sobrevive al reinicio");
        assert_eq!(node(&workflows[0], "plan").status, NodeStatus::Verified);
        assert_eq!(node(&workflows[0], "work").status, NodeStatus::Failed);
        assert!(events.windows(2).all(|w| w[1].seq == w[0].seq + 1), "sin huecos");
        d.fake.hold.borrow_mut().clear();
        c.call(retry("work")).await.unwrap();
        sleep(Duration::from_millis(50)).await;
        assert_eq!(node(&c.workflow().await, "work").status, NodeStatus::Queued, "en pausa");
        c.call(Command::SetRunning { running: true }).await.unwrap();
        c.until_status(WorkflowStatus::Checkpoint).await;
        c.call(Command::Create { spec: d.spec() }).await.unwrap();
        assert!(d.dir.path().join("data/worktrees/wf-1").exists());
    });
}

/// Un corte brusco deja nodos en marcha en la base de datos.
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
        let wf = d.client().await.workflow().await;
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
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Queued);
        d.fake.no_memory.set(false);
        // Nadie envía órdenes: lo despierta el temporizador lento.
        sleep(Duration::from_millis(5500)).await;
        c.until_status(WorkflowStatus::Checkpoint).await;
    });
}

#[test]
fn slow_client_is_dropped_without_blocking_others() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let (mut slow, mut c) = (d.client().await, d.client().await);
        c.at_gate(&d).await;
        // Pide diffs de ~4 MB y no lee ninguno.
        let read = Command::ReadDiff { workflow: WF, node: "gate".try_into().unwrap() };
        for id in 0..8 {
            slow.send(id, read.clone()).await;
        }
        let begin = std::time::Instant::now();
        c.workflow().await;
        assert!(begin.elapsed() < Duration::from_secs(2));
        sleep(Duration::from_millis(500)).await;
        // Lo ya enviado se puede leer; después, la conexión está cerrada.
        let mut rest = vec![];
        let end = timeout(Duration::from_secs(5), slow.reader.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "debe haberse cerrado");
        assert!(rest.len() < 8 * 3 * 1024 * 1024);
        c.workflow().await;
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
        let node = "work".try_into().unwrap();
        let log = Command::ReadLog { workflow: WF, node, start: 0, count: u32::MAX };
        let Ok(Reply::Log { total: 3, lines, .. }) = c.call(log).await else { panic!() };
        assert!(!lines.is_empty() && lines.len() <= 3);
    });
}

#[test]
fn create_enforces_limits() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let mut create = async |edit: &dyn Fn(&mut WorkflowSpec)| {
            let mut spec = d.spec();
            edit(&mut spec);
            c.call(Command::Create { spec }).await
        };
        let agent = |prompt: String, model: Option<&str>| NodeKind::Agent {
            prompt,
            engine: Engine::new(Tool::Claude, model),
            may_ask: false,
        };
        assert!(create(&|s| s.nodes[0].kind = agent("x".repeat(40_000), None)).await.is_err());
        assert!(create(&|s| s.nodes[0].kind = agent("x".into(), Some("--yolo"))).await.is_err());
        let hidden = |s: &mut WorkflowSpec| {
            s.nodes[2].kind = NodeKind::Command { run: "true\u{202e}".into(), fix: None };
        };
        assert!(create(&hidden).await.is_err());
        assert!(create(&|s| s.edges[0].label = "x".repeat(300_000)).await.is_err());
        assert!(create(&|s| s.repo = "/no/existe".into()).await.is_err());
        assert!(create(&|s| s.base_branch = "missing".into()).await.is_err());
        assert!(create(&|s| s.nodes[0].kind = agent("x".into(), Some("opus"))).await.is_ok());
    });
}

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
fn second_instance_is_refused() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        d.client().await;
        let error = start(d.dir.path(), &d.fake).1.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("otro stardustd"));
        // Las credenciales en uso son de la primera instancia.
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
        c.create(d.job(Delivery::PullRequest)).await;
        let wf = c.until_status(WorkflowStatus::Checkpoint).await;
        let phases =
            ["contexto", "preflight", "implementar", "gate", "revision", "ajustes", "gate-final"];
        assert_eq!(d.fake.runs(), phases.map(|p| format!("wf1-{p}-1")));
        let created = d.fake.worktrees.borrow().iter().filter(|w| w.0).count();
        assert_eq!(created, 1, "conserva lo que instaló preflight");
        // Contexto y Revisión no aportan cambios.
        assert_eq!(node(&wf, "contexto").commit.as_deref(), Some("base"));
        assert_eq!(node(&wf, "revision").commit, node(&wf, "gate").commit);
        assert_eq!(node(&wf, "revision").diff, DiffStat::default());
        let engines = d.fake.engines.borrow().clone();
        assert_eq!(engines[0], ("wf1-contexto-1".into(), Engines::recommended().deep));
        assert_eq!(engines[3], ("wf1-ajustes-1".into(), Engines::recommended().standard));

        // Nada sale del equipo hasta aprobar, y un fallo deja el gate abierto.
        assert!(d.fake.pull_requests.borrow().is_empty());
        let commit = node(&wf, "aprobacion").commit.clone().unwrap();
        let approve = Command::Approve {
            workflow: WF,
            node: "aprobacion".try_into().unwrap(),
            commit: commit.clone(),
        };
        assert!(c.call(approve.clone()).await.is_err());
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Checkpoint);
        d.fake.delivery_error.set(false);
        c.call(approve).await.unwrap();
        let wf = c.workflow().await;
        assert_eq!(wf.delivered.as_deref(), Some("https://github.com/a/b/pull/7"));
        assert!(d.fake.merges.borrow().is_empty());
        let [sent, branch, base, title, body] = d.fake.pull_requests.borrow()[0].clone();
        assert_eq!((sent, base.as_str()), (commit, "main"));
        assert_eq!(
            (branch.as_str(), title.as_str()),
            ("stardust/wf-1-anade-el-login", "Añade el login")
        );
        for text in [
            "## Qué cambia",
            "resumen de implementar",
            "## Criterios y plan",
            "resumen de contexto",
            "## Revisión",
            "resumen de revision",
            "## Comprobaciones",
            "pnpm check",
        ] {
            assert!(body.contains(text), "{text}\n{body}");
        }
    });
}

#[test]
fn questions_are_answered_once_and_reach_the_next_attempt() {
    local(async {
        let d = Daemon::new(Fake { asks: Cell::new(2), ..Fake::default() }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        a.create(d.spec()).await;
        let asking =
            |wf: &Workflow| wf.attention().is_some_and(|a| a.kind == AttentionKind::Decide);
        let wf = a.until("preguntas", asking).await;
        assert_eq!(node(&wf, "plan").questions, ["¿A o B?", "¿Y C?"]);
        assert!(a.call(answer("work", "x")).await.is_err(), "work no ha preguntado");
        assert!(a.call(answer("plan", " ")).await.is_err());

        // Dos respuestas a la vez: solo una cuenta y solo se lanza un intento.
        a.send(1, answer("plan", "la A")).await;
        b.send(1, answer("plan", "la B")).await;
        let (first, second) = (a.reply().await.1, b.reply().await.1);
        assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
        let chosen = if first.is_ok() { "la A" } else { "la B" };
        a.until("segunda ronda", |wf| asking(wf) && node(wf, "plan").attempt == 2).await;
        let prompt = d.fake.prompt("wf1-plan-2");
        assert!(prompt.contains("¿A o B?") && prompt.contains(chosen));

        a.call(answer("plan", "la segunda")).await.unwrap();
        a.until_status(WorkflowStatus::Checkpoint).await;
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
        let wf = c.until_status(WorkflowStatus::Checkpoint).await;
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
        assert!(prompt.contains("No vale relajar") && prompt.contains("no fiables"));

        let verify = node(&wf, "verify");
        assert_eq!((verify.attempt, verify.tokens, verify.cost_usd), (1, 50, 2.5));
        assert!(verify.summary.contains("intento 3") && verify.summary.contains("resumen de f2"));
        let rounds: Vec<_> =
            verify.steps.iter().filter(|s| s.tool != "Bash").map(|s| s.tool.as_str()).collect();
        let expected = [
            "verify, intento 1",
            "Corrección 1",
            "verify, intento 2",
            "Corrección 2",
            "verify, intento 3",
        ];
        assert_eq!(rounds, expected);
        let ids: HashSet<_> = verify.steps.iter().map(|s| &s.id).collect();
        assert_eq!(ids.len(), verify.steps.len(), "los pasos de cada vuelta no se mezclan");

        let log = c.log("verify").await;
        assert_eq!(log.len() as u64, verify.log_lines);
        assert_eq!((log.len(), log[4].as_str()), (20, "── Corrección 1 ──"));
        assert_eq!(log[8..10], ["── verify, intento 2 ──", "salida de wf1-verify-1-r2"]);
    });
}

#[test]
fn fixing_gives_up_and_ignores_infrastructure_errors() {
    local(async {
        let d = Daemon::new(Fake { commands_fail: Cell::new(9), ..Fake::default() }).await;
        let mut c = d.client().await;
        c.create(d.fixing(2)).await;
        let wf = c.until_node("verify", NodeStatus::Failed).await;
        assert!(node(&wf, "verify").error.as_ref().unwrap().contains("tras 2 correcciones"));
        assert_eq!(d.fake.runs().len(), 2 + 3 + 2);

        d.fake.commands_error.set(true);
        c.call(retry("verify")).await.unwrap();
        let wf = c.until("segundo intento", |wf| {
            let n = node(wf, "verify");
            n.attempt == 2 && n.status == NodeStatus::Failed
        });
        assert!(node(&wf.await, "verify").error.as_ref().unwrap().contains("tiempo máximo"));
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
        c.call(Command::Cancel { workflow: WF }).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert!(d.fake.runs().last().unwrap().ends_with("-f1"), "no repite la comprobación");
        let wf = c.workflow().await;
        assert_eq!(node(&wf, "verify").error.as_deref(), Some("detenido por ti"));
        assert_eq!(d.fake.commits.get(), 1, "no guarda la corrección a medias");
        d.fake.commands_fail.set(0);
        c.call(retry("verify")).await.unwrap();
        c.until_status(WorkflowStatus::Checkpoint).await;
    });
}

/// `work` se cancela pero tarda en morir; `plan`, anterior y con el mismo worktree, debe esperar.
#[test]
fn retrying_an_earlier_phase_waits_for_the_shared_worktree() {
    local(async {
        let d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("work") }).await;
        let mut c = d.client().await;
        c.create(d.spec()).await;
        c.until("work en marcha", |_| d.fake.runs().len() == 2).await;
        c.call(Command::Cancel { workflow: WF }).await.unwrap();
        d.fake.hold.borrow_mut().clear();
        c.call(retry("plan")).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(node(&c.workflow().await, "plan").status, NodeStatus::Queued);
        assert_eq!(d.fake.worktrees.borrow().len(), 2, "no se toca un worktree en uso");
        d.fake.release.notify_one();
        c.until_status(WorkflowStatus::Checkpoint).await;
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
        // plan → {work, verify} → gate
        spec.edges[1].from = "plan".try_into().unwrap();
        let edge = EdgeSpec {
            from: "work".try_into().unwrap(),
            to: "gate".try_into().unwrap(),
            label: String::new(),
        };
        spec.edges.push(edge);
        c.create(spec).await;
        c.until_status(WorkflowStatus::Checkpoint).await;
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
        c.call(Command::Cancel { workflow: WF }).await.unwrap();
        c.call(retry("plan")).await.unwrap();
        c.until("segundo intento", |wf| node(wf, "plan").attempt == 2).await;
        sleep(GIT_LIMIT).await;
        let wf = c.until_node("plan", NodeStatus::Failed).await;
        assert!(node(&wf, "plan").error.as_ref().unwrap().contains("sin respuesta"));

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
        let wf = c.until("omitidas", |wf| node(wf, "plan").steps.len() >= 20).await;
        assert!(
            node(&wf, "plan")
                .steps
                .iter()
                .all(|s| s.detail.len() < 210 && !s.detail.contains('\x1b'))
        );
        let begin = Instant::now();
        c.workflow().await;
        assert!(begin.elapsed() < Duration::from_secs(1), "el motor sigue atendiendo");
        // El agente no puede desalojar los eventos de los demás.
        sleep(Duration::from_millis(500)).await;
        let Ok(Reply::State { events, .. }) = c.call(Command::Subscribe).await else { panic!() };
        assert!(events.iter().any(|e| e.kind == EventKind::Spawn));
        assert!(events.iter().any(|e| e.message.contains("demasiadas llamadas")));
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
            assert_eq!(backends[0].problem.as_deref(), Some("sin sesión"));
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
        db.execute("UPDATE workflows SET data = '{' WHERE id = 1", []).unwrap();
        drop(db);
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        let mut c = d.client().await;
        let Ok(Reply::State { workflows, events, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        assert_eq!(workflows.iter().map(|w| w.id.0).collect::<Vec<_>>(), [2]);
        assert!(events.iter().any(|e| e.message.contains("WF-01 no se pudo leer")));
        let Ok(Reply::Created { workflow }) = c.call(Command::Create { spec: d.spec() }).await
        else {
            panic!()
        };
        assert_eq!(workflow, WorkflowId(3));
    });
}

#[test]
fn discard_waits_for_the_dying_and_forgets_everything() {
    local(async {
        let mut d = Daemon::new(Fake { stubborn: Cell::new(true), ..holding("work") }).await;
        let (mut a, mut b) = (d.client().await, d.client().await);
        a.create(d.spec()).await;
        a.until("herramienta en curso", |wf| !node(wf, "work").steps.is_empty()).await;
        b.workflow().await;
        let logs = d.dir.path().join("data/logs");
        fs::create_dir_all(&logs).unwrap();
        for name in ["wf1-plan-1.log", "wf1-work-1-r1.log", "wf12-plan-1.log"] {
            fs::write(logs.join(name), "x").unwrap();
        }

        a.send(7, DISCARD).await;
        sleep(Duration::from_millis(50)).await;
        assert!(d.fake.removed.borrow().is_empty(), "el agente aún no ha muerto");
        let wf = b.workflow().await;
        assert_eq!(node(&wf, "work").error.as_deref(), Some("detenido por ti"));
        for command in [retry("work"), answer("work", "x"), Command::Cancel { workflow: WF }] {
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
            let gone = |m: &ServerMessage| matches!(m, ServerMessage::Discarded { workflow: WF });
            assert!(c.seen.iter().any(gone), "se avisa a todos");
        }
        d.fake.hold.borrow_mut().clear();
        d.restart().await;
        let mut c = d.client().await;
        let Ok(Reply::State { workflows, .. }) = c.call(Command::Subscribe).await else { panic!() };
        assert!(workflows.is_empty());
        let created = c.call(Command::Create { spec: d.spec() }).await;
        let new = matches!(created, Ok(Reply::Created { workflow: WorkflowId(2) }));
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
        let Ok(Reply::State { workflows, events, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        assert!(workflows.is_empty());
        let last = events.last().unwrap();
        assert_eq!(last.kind, EventKind::Fault);
        assert!(last.message.contains("stardust/wf-1/gate"), "{}", last.message);
    });
}

/// El daemon muere mientras borra: al volver, termina.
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
            let Ok(Reply::State { workflows, .. }) = state else { panic!() };
            if workflows.is_empty() {
                return assert_eq!(traces(&d), Vec::<String>::new());
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se reanuda");
    });
}

fn say(session: SessionId, text: &str) -> Command {
    Command::Say { session, text: text.into() }
}

fn problem(entries: &[Entry]) -> &str {
    let Some(Entry::Problem { text }) = entries.last() else { panic!("{entries:?}") };
    text
}

#[tokio::test]
async fn a_session_talks_delivers_and_goes_on() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let id = client.open(&daemon, "Añade la resta\ncon su test").await;
            let (session, entries) = client.turn(id).await;
            assert_eq!((session.title.as_str(), session.cost_usd), ("Añade la resta", 0.5));
            assert_eq!(session.base_branch, "main");
            let text = |text: &str| Entry::Agent { text: text.into() };
            assert_eq!((&entries[1], &entries[3]), (&text("Va"), &text("hecho")));
            assert!(matches!(&entries[2], Entry::Step { failed: Some(false), .. }));

            let commit = session.commit.unwrap();
            let deliver = |commit: &str, delivery| Command::Deliver {
                session: id,
                commit: commit.into(),
                delivery,
            };
            let stale = client.call(deliver("otro", Delivery::Merge)).await;
            assert!(stale.unwrap_err().contains("revísalos otra vez"));
            client.call(deliver(&commit, Delivery::PullRequest)).await.unwrap();
            assert_eq!(client.turn(id).await.0.commit.as_ref(), Some(&commit));
            client.call(deliver(&commit, Delivery::Merge)).await.unwrap();
            let (session, _) = client.turn(id).await;
            assert_eq!((session.commit, session.diff.files), (None, 0));
            assert_eq!(*daemon.fake.merges.borrow(), [("base".into(), commit)]);

            // El mismo agente recibe el segundo mensaje, y lo nuevo parte de lo fusionado.
            client.call(say(id, "ahora la división")).await.unwrap();
            client.turn(id).await;
            let said = daemon.fake.said.borrow().clone();
            assert_eq!((said.len(), &said[0].0), (2, &said[1].0));
            client.call(Command::ReadSessionDiff { session: id }).await.unwrap();
            assert_eq!(daemon.fake.diffs.borrow().last().unwrap().0, "fusionado");

            client.call(Command::CloseSession { session: id }).await.unwrap();
            assert!(client.sessions().await.is_empty());
            assert_eq!(daemon.fake.talking.get(), 0);
            assert_eq!(*daemon.fake.removed.borrow(), ["stardust/sesion-1"]);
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
            assert!(client.call(say(id, "y más")).await.unwrap_err().contains("trabajando"));
            client.call(Command::Interrupt { session: id }).await.unwrap();
            let (_, entries) = client.turn(id).await;
            assert!(matches!(entries.last(), Some(Entry::Note { .. })), "{entries:?}");
            assert!(matches!(&entries[2], Entry::Step { failed: Some(true), .. }));

            client.call(say(id, "muere")).await.unwrap();
            let (session, entries) = client.turn(id).await;
            assert_eq!(problem(&entries), "se ha caído");
            assert!(session.commit.is_some(), "guarda lo que dejó a medias");

            // Se reanuda la misma conversación, con lo hablado por si no se puede.
            client.call(say(id, "cuelga")).await.unwrap();
            while daemon.fake.said.borrow().len() < 3 {
                sleep(Duration::from_millis(5)).await;
            }
            let (first, last) =
                (daemon.fake.said.borrow()[0].clone(), daemon.fake.said.borrow()[2].clone());
            assert!(first.0 != last.0 && last.1 == "cuelga");
            let (resume, history) = daemon.fake.resumed.borrow()[1].clone();
            assert_eq!(resume, Some(first.0.clone()));
            assert!(history.contains("Persona: muere"));

            daemon.restart().await;
            assert_eq!(daemon.fake.talking.get(), 0);
            let mut client = daemon.client().await;
            let (session, entries) = client.turn(id).await;
            assert_eq!(session.cost_usd, 0.5);
            assert!(!problem(&entries).is_empty());
            client.call(say(id, "sigue")).await.unwrap();
            assert_eq!(client.turn(id).await.0.cost_usd, 1.);
            assert_eq!(daemon.fake.resumed.borrow().last().unwrap().0, Some(first.0));

            client.call(Command::CloseSession { session: id }).await.unwrap();
            daemon.restart().await;
            let mut client = daemon.client().await;
            assert!(client.sessions().await.is_empty());
            assert_eq!(client.open(&daemon, "otra").await, SessionId(2), "no repite el número");
        })
        .await;
}

#[tokio::test]
async fn sessions_need_a_repository_memory_and_a_valid_model() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            let mut client = daemon.client().await;
            let open = |repo: PathBuf, model| Command::OpenSession {
                place: Place::Folder { repo },
                base: None,
                engine: Engine::new(Tool::Codex, model),
                text: "hola".into(),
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
            let rename = Command::RenameProject { project, name: "Cobros".into() };
            client.call(rename).await.unwrap();

            let inside = client.open_in(Place::Project { project }, "hola").await;
            let alone = client.open(&daemon, "hola").await;
            assert_eq!(client.turn(inside).await.0.project, Some(project));
            assert_eq!(client.turn(alone).await.0.project, None);

            daemon.restart().await;
            let mut client = daemon.client().await;
            let Ok(Reply::State { projects, .. }) = client.call(Command::Subscribe).await else {
                panic!()
            };
            assert_eq!((projects.len(), projects[0].name.as_str()), (1, "Cobros"));
            assert_eq!(client.turn(inside).await.0.project, Some(project));

            client.call(Command::RemoveProject { project }).await.unwrap();
            assert!(repo.exists());
            assert_eq!(client.turn(inside).await.0.project, None);
            let gone = Command::RenameProject { project, name: "x".into() };
            assert!(client.call(gone).await.is_err());
            daemon.restart().await;
            let mut client = daemon.client().await;
            assert_eq!(client.turn(inside).await.0.project, None);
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
            // Ni se intenta: ya es de un proyecto.
            let error = client.call(clone("ana/x", "a/repo")).await.unwrap_err();
            assert!(error.contains("«Pagos»"), "{error}");
            assert_eq!(daemon.fake.cloned.borrow().len(), 1);
            // Mismas comprobaciones que una carpeta existente; lo clonado se conserva.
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
            // El motor sigue atendiendo.
            let error = client.call(clone.clone()).await.unwrap_err();
            assert!(error.contains("ya se está clonando"), "{error}");
            client.send(8, cancel).await;
            let mut replies = [client.reply().await, client.reply().await];
            replies.sort_by_key(|(id, _)| *id);
            assert_eq!(replies[0].1.as_ref().unwrap_err(), "clonación cancelada");
            assert!(replies[1].1.is_ok());

            // Apagar también la detiene.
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
            // Como si se hubiera perdido la base de datos con una sesión abierta.
            let old = daemon.dir.path().join("data/worktrees/sesion-1");
            fs::create_dir_all(&old).unwrap();
            let mut client = daemon.client().await;
            let place = Place::Folder { repo: daemon.dir.path().join("repo") };
            let list = client.call(Command::Branches { place: place.clone() }).await;
            let Ok(Reply::Branches { current, branches }) = list else { panic!("{list:?}") };
            assert_eq!((current.as_deref(), branches.len()), (Some("main"), 1));
            let open = |base: &str| Command::OpenSession {
                place: place.clone(),
                base: Some(base.into()),
                engine: Engine::default(),
                text: "hola".into(),
            };
            let error = client.call(open("stardust/sesion-1")).await.unwrap_err();
            assert!(error.contains("rama de trabajo"), "{error}");
            let Ok(Reply::SessionOpened { session }) = client.call(open("otra")).await else {
                panic!()
            };
            let (session, _) = client.turn(session).await;
            assert_eq!((session.id, session.base_branch.as_str()), (SessionId(2), "otra"));
            assert_eq!(session.branch, "stardust/sesion-2");
            assert!(session.worktree.exists() && old.exists(), "no pisa la anterior");
        })
        .await;
}

#[tokio::test]
async fn sessions_share_memory_and_obey_the_pause() {
    LocalSet::new()
        .run_until(async {
            let daemon = Daemon::new(Fake::default()).await;
            // Cabe uno: la reserva y lo de un agente y medio.
            daemon.fake.memory_mb.set(1024 + 700 + 350);
            let mut client = daemon.client().await;
            let first = client.open(&daemon, "cuelga").await;
            let open = || Command::OpenSession {
                place: Place::Folder { repo: daemon.dir.path().join("repo") },
                base: None,
                engine: Engine::default(),
                text: "hola".into(),
            };
            let error = client.call(open()).await.unwrap_err();
            assert!(error.contains("no hay memoria"), "{error}");
            daemon.fake.memory_mb.set(0);

            client.call(Command::SetRunning { running: false }).await.unwrap();
            let error = client.call(open()).await.unwrap_err();
            assert!(error.contains("en pausa"), "{error}");
            // Lo que estaba en marcha sigue, y se puede parar.
            client.call(Command::Interrupt { session: first }).await.unwrap();
            client.turn(first).await;
            assert!(client.call(say(first, "sigue")).await.unwrap_err().contains("en pausa"));
            client.call(Command::SetRunning { running: true }).await.unwrap();
            client.call(say(first, "sigue")).await.unwrap();
            client.turn(first).await;
            assert_eq!(client.sessions().await.len(), 1);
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
            // Quien mira aplica los cambios y acaba con lo mismo que el daemon.
            let mut seen = Conversation::default();
            loop {
                match watcher.receive().await.expect("sigue conectado") {
                    ServerMessage::Conversation { updates, .. } => {
                        updates.into_iter().for_each(|u| seen.apply(u));
                    }
                    ServerMessage::Session { session }
                        if session.status == SessionStatus::Waiting && session.commit.is_some() =>
                    {
                        break;
                    }
                    _ => {}
                }
            }
            let (_, entries) = client.turn(id).await;
            assert!(seen.forgotten > 0 && entries.len() > 3);
            assert_eq!(Vec::from(seen.entries), entries);
        })
        .await;
}
