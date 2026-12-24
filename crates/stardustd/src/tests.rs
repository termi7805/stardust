//! Pruebas del daemon completo, por su socket real y con git y procesos simulados.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fs,
    future::Future,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use anyhow::{Result, bail};
use stardust_core::{
    DiffStat, EventKind, Node, NodeStatus, Workflow, WorkflowId, WorkflowSpec, WorkflowStatus,
    protocol::{self, Command, Reply, Request, ServerMessage},
};
use stardust_runtime::{
    git::{Committed, Worktree},
    run::{Job, RunEvent, RunRequest},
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

#[derive(Default)]
struct Fake {
    commits: Cell<u32>,
    /// Nodos que esperan a `release` o a que los cancelen.
    hold: RefCell<HashSet<String>>,
    /// Nodos que tardan en morir tras cancelarlos y aun así dicen haber terminado bien.
    stubborn: Cell<bool>,
    release: Notify,
    prompts: RefCell<Vec<(String, String)>>,
    parents: RefCell<Vec<(String, Vec<String>)>>,
    merges: RefCell<Vec<String>>,
    merge_error: Cell<bool>,
    slow_merge: Cell<bool>,
    removed: RefCell<Vec<String>>,
    diffs: RefCell<Vec<(String, String)>>,
    no_memory: Cell<bool>,
}

impl Fake {
    fn next_commit(&self) -> String {
        self.commits.set(self.commits.get() + 1);
        format!("c{}", self.commits.get())
    }

    fn prompt(&self, run: &str) -> String {
        let prompts = self.prompts.borrow();
        prompts.iter().find(|(name, _)| name == run).expect("no se ha ejecutado").1.clone()
    }
}

impl Backend for Fake {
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
        fs::create_dir_all(path)?;
        self.parents.borrow_mut().push((branch.into(), parents.to_vec()));
        Ok(Worktree { path: path.into(), branch: branch.into(), base: parents.join("+") })
    }

    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let prompt = match &request.job {
            Job::Agent { prompt, .. } => prompt.clone(),
            Job::Command { run } => run.clone(),
        };
        self.prompts.borrow_mut().push((request.name.clone(), prompt));
        let step = |detail: &str| RunEvent::StepStarted {
            id: "s1".into(),
            tool: "Bash".into(),
            detail: detail.into(),
        };
        events.send(step("ls")).await?;
        events.send(RunEvent::LogLines(3)).await?;
        let node = request.worktree.file_name().unwrap().to_str().unwrap().to_owned();
        if self.hold.borrow().contains(&node) {
            tokio::select! {
                _ = self.release.notified() => {}
                _ = cancel.cancelled() => {
                    if !self.stubborn.get() {
                        bail!("cancelado");
                    }
                    events.send(step("tardío")).await?;
                    self.release.notified().await;
                }
            }
        }
        Ok(format!("resumen de {node}"))
    }

    async fn commit(&self, _: &Target, _: &Worktree, _: &str) -> Result<Committed> {
        let diff = DiffStat { files: 1, added: 2, removed: 0 };
        Ok(Committed { commit: self.next_commit(), diff })
    }

    async fn diff_stat(&self, _: &Target, _: &str, _: &str) -> Result<DiffStat> {
        Ok(DiffStat { files: 1, added: 2, removed: 0 })
    }

    async fn diff(&self, _: &Target, a: &str, b: &str, max: usize) -> Result<(String, bool)> {
        self.diffs.borrow_mut().push((a.into(), b.into()));
        // El peor caso al escapar en JSON.
        Ok(("\x01".repeat(max), true))
    }

    async fn merge(&self, _: &Target, commit: &str, _: &str) -> Result<String> {
        if self.slow_merge.get() {
            self.release.notified().await;
        }
        if self.merge_error.get() {
            bail!("el checkout tiene cambios sin guardar");
        }
        self.merges.borrow_mut().push(commit.into());
        Ok("fusionado".into())
    }

    async fn remove(&self, _: &Target, path: &Path, branch: &str) -> Result<()> {
        fs::remove_dir_all(path)?;
        self.removed.borrow_mut().push(branch.into());
        Ok(())
    }

    async fn read_log(&self, _: &Path, _: u64, _: u32) -> Result<Vec<String>> {
        Ok(vec!["\x01".repeat(100_000); 1000])
    }

    fn memory(&self) -> Memory {
        Memory { available_mb: if self.no_memory.get() { 100 } else { 32_000 }, total_mb: 32_000 }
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
    let config = Config::new(dir.join("run"), dir.join("data"));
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

    fn spec(&self) -> WorkflowSpec {
        let repo = self.dir.path().join("repo");
        WorkflowSpec::standard("Demo", repo, "main", "haz algo", "cargo test")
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
        self.call(Command::Create { spec: daemon.spec() }).await.unwrap();
        let wf = self.until_status(WorkflowStatus::Checkpoint).await;
        node(&wf, "gate").commit.clone().unwrap()
    }
}

fn node<'a>(wf: &'a Workflow, id: &str) -> &'a Node {
    wf.node(&id.try_into().unwrap()).unwrap()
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
        assert_eq!(c.at_gate(&d).await, "c3", "el gate revisa lo que produjo verify");
        assert!(d.fake.merges.borrow().is_empty(), "nada se fusiona sin aprobación");

        let work = d.fake.prompt("wf1-work-1");
        assert!(work.contains("resumen de plan") && work.contains("no fiables"));
        assert_eq!(d.fake.prompt("wf1-verify-1"), "cargo test");
        let parents = d.fake.parents.borrow().clone();
        assert_eq!(parents[0], ("stardust/wf-1/plan".into(), vec!["base".into()]));
        assert_eq!(parents[1], ("stardust/wf-1/work".into(), vec!["c1".into()]));

        for id in ["gate", "work"] {
            let node = id.try_into().unwrap();
            let diff = c.call(Command::ReadDiff { workflow: WF, node }).await;
            assert!(matches!(diff, Ok(Reply::Diff { truncated: true, .. })));
        }
        let expected = [("base".into(), "c3".into()), ("c1".into(), "c2".into())];
        assert_eq!(*d.fake.diffs.borrow(), expected);

        c.call(approve("c3")).await.unwrap();
        c.until_status(WorkflowStatus::Completed).await;
        assert_eq!(*d.fake.merges.borrow(), ["c3"], "se fusiona exactamente lo revisado");
        while d.fake.removed.borrow().len() < 4 {
            sleep(Duration::from_millis(5)).await;
        }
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
        let d = Daemon::new(Fake { slow_merge: Cell::new(true), ..Fake::default() }).await;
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
        let d = Daemon::new(Fake { merge_error: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        let commit = c.at_gate(&d).await;
        assert!(c.call(approve(&commit)).await.unwrap_err().contains("sin guardar"));
        assert_eq!(c.workflow().await.status(), WorkflowStatus::Checkpoint);
        assert!(d.fake.removed.borrow().is_empty());
        d.fake.merge_error.set(false);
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
        assert_eq!(node(&wf, "work").error.as_deref(), Some("cancelado"));
        assert!(
            c.call(Command::Cancel { workflow: WF }).await.is_err(),
            "ya no hay nada en marcha"
        );
        assert!(d.dir.path().join("data/worktrees/wf-1/work").exists());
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
        let Ok(Reply::State { workflows, events, system }) = c.call(Command::Subscribe).await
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
        let node = "work".try_into().unwrap();
        let log = Command::ReadLog { workflow: WF, node, start: 0, count: u32::MAX };
        let Ok(Reply::Log { total: 3, lines, .. }) = c.call(log).await else { panic!() };
        assert!(!lines.is_empty() && lines.len() < 1000);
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
        let agent = |prompt: String, model: Option<&str>| stardust_core::NodeKind::Agent {
            prompt,
            model: model.map(Into::into),
        };
        assert!(create(&|s| s.nodes[0].kind = agent("x".repeat(40_000), None)).await.is_err());
        assert!(create(&|s| s.nodes[0].kind = agent("x".into(), Some("--yolo"))).await.is_err());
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
