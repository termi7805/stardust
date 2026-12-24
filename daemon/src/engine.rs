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

use anyhow::{Context, Result, anyhow, bail};
use stardust_core::{
    Backend as Tool, Capacity, Delivery, Event, EventKind, Node, NodeId, NodeKind, NodeStatus,
    Project, ProjectId, StepStatus, ToolStep, Workflow, WorkflowId, WorkflowSpec, WorkflowStatus,
    is_deceptive,
    protocol::{
        BackendInfo, Command, MAX_LINE_BYTES, MAX_LOG_LINES, ModelInfo, Reply, ServerMessage,
        System,
    },
    ready_nodes,
};
use stardust_runtime::{github::PullRequest, run::RunEvent};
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
    prompt,
    server::{Outbox, Responder, encode},
    store::{Record, Saved, Segment, Store},
    text::{clip, visible_line},
};

pub use clones::CloneMsg;
pub use sessions::SessionMsg;
use sessions::Sessions;

mod clones;
mod projects;
mod sessions;

const NOTIFY_DELAY: Duration = Duration::from_millis(100);
/// Los cambios sin importancia (log, consumo, herramientas) se guardan agrupados.
const SOFT_SAVE_DELAY: Duration = Duration::from_secs(2);
/// Solo late si hay clientes suscritos o nodos esperando memoria.
const TICK: Duration = Duration::from_secs(5);
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
/// Lo que tarda en notarse en `MemAvailable` un nodo recién lanzado.
const WARMUP_MS: u64 = 20_000;
/// Lecturas de git que alguien está esperando.
const READ_LIMIT: Duration = Duration::from_secs(30);
/// Más que lo que espera el runtime, que así puede limpiar.
const MODELS_LIMIT: Duration = Duration::from_secs(60);
const GITHUB_LIMIT: Duration = Duration::from_secs(180);
/// Solo se miran archivos: basta para juntar preguntas seguidas.
const BACKENDS_CACHE: Duration = Duration::from_secs(2);
/// Pedir los modelos arranca la herramienta, y cambian muy de vez en cuando.
const MODELS_CACHE: Duration = Duration::from_secs(60 * 60);

const MAX_SPEC_BYTES: usize = 256 * 1024;
const MAX_PROMPT_BYTES: usize = 32 * 1024;
const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_DIRECTIVES: usize = 12;
const MAX_WORKFLOW_DIRECTIVES: usize = 64;
const MAX_ACTIVE_WORKFLOWS: usize = 100;
/// Workflows terminados que se cargan al arrancar; los demás siguen en la base de datos.
const MAX_LOADED_COMPLETED: usize = 100;
const MAX_SUMMARY_BYTES: usize = 16 * 1024;
const MAX_STEPS: usize = 200;
/// Un agente no puede desalojar del historial los eventos de los demás.
const MAX_TOOL_EVENTS: u32 = 500;
const MAX_QUESTIONS: usize = 10;
const MAX_QUESTION_BYTES: usize = 1000;
const MAX_ISSUE_BYTES: usize = 24 * 1024;
/// Lo detuvo una persona: no es una avería.
const STOPPED: &str = "detenido por ti";
pub const RECENT_EVENTS: usize = 200;
/// JSON puede sextuplicar el tamaño al escapar controles: así un diff o un log siempre caben.
const MAX_RAW_BYTES: usize = MAX_LINE_BYTES / 7;
const MAX_LOG_LINE_BYTES: usize = 8 * 1024;
const MAX_STATE_BYTES: usize = MAX_LINE_BYTES * 3 / 4;

pub type Key = (WorkflowId, NodeId);

pub enum Msg {
    Request {
        respond: Responder,
        command: Command,
    },
    /// Resultado de comprobar el repositorio de un `Create`.
    Checked {
        respond: Responder,
        spec: WorkflowSpec,
        result: Result<PathBuf>,
    },
    /// Cabeza de la rama base de la que partirán las raíces del workflow.
    Pinned {
        workflow: WorkflowId,
        result: Result<String>,
    },
    Progress {
        key: Key,
        attempt: u32,
        batch: Batch,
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
    /// Comprobada la carpeta de un `CreateProject`.
    ProjectChecked {
        respond: Responder,
        name: String,
        result: Result<PathBuf>,
    },
    Clone(CloneMsg),
    Session(SessionMsg),
    /// Se ha borrado lo que tenía en disco un workflow descartado, salvo `left`.
    Wiped {
        workflow: WorkflowId,
        left: Vec<String>,
    },
}

struct Job {
    attempt: u32,
    cancel: CancellationToken,
    path: PathBuf,
    tool_events: u32,
}

/// Lo aprobado, tal como sale del equipo.
struct Shipment {
    target: Target,
    delivery: Delivery,
    base: String,
    commit: String,
    branch: String,
    title: String,
    body: String,
}

/// Único dueño del estado. El trabajo lento va en tareas aparte que responden con [`Msg`].
pub struct Engine<B> {
    config: Config,
    backend: Rc<B>,
    store: Store,
    tx: mpsc::Sender<Msg>,

    records: BTreeMap<WorkflowId, Record>,
    projects: BTreeMap<ProjectId, Project>,
    clones: clones::Clones,
    sessions: Sessions,
    next_workflow: u32,
    next_event: u64,
    recent: VecDeque<Event>,
    running: bool,
    stopping: bool,

    /// Tareas vivas. Tras cancelar, el nodo ya figura como fallido pero su tarea sigue aquí
    /// hasta que muere el último proceso; mientras tanto no se relanza.
    jobs: HashMap<Key, Job>,
    delivering: HashSet<WorkflowId>,
    pinning: HashSet<WorkflowId>,
    /// Workflows que se están descartando y quién espera a que termine.
    discarding: HashMap<WorkflowId, Vec<Responder>>,
    backends: Option<(Instant, Vec<BackendInfo>)>,
    backends_waiting: Vec<Responder>,
    models: HashMap<Tool, (Instant, Vec<ModelInfo>)>,
    models_waiting: HashMap<Tool, Vec<Responder>>,

    subscribers: Vec<Outbox>,
    /// Pendiente de avisar y de guardar, respectivamente.
    changed: HashSet<WorkflowId>,
    unsaved: HashSet<WorkflowId>,
    unsaved_discards: Vec<WorkflowId>,
    unsaved_events: Vec<Event>,
    /// Hay un cambio de estado: planificar y guardar ya.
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
            projects,
            events,
            running,
            next_workflow,
            next_session,
            next_event,
            warnings,
        } = saved;
        let mut records: BTreeMap<_, _> = records.into_iter().map(|r| (r.workflow.id, r)).collect();

        let completed: Vec<_> = records
            .values()
            .filter(|r| r.workflow.status() == WorkflowStatus::Completed && !r.discarding)
            .map(|r| r.workflow.id)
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
            next_workflow,
            next_event,
            recent: events.into(),
            running,
            stopping: false,
            jobs: HashMap::new(),
            delivering: HashSet::new(),
            pinning: HashSet::new(),
            discarding: HashMap::new(),
            backends: None,
            backends_waiting: vec![],
            models: HashMap::new(),
            models_waiting: HashMap::new(),
            subscribers: vec![],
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
        // Por si el daemon murió justo al quitar un proyecto.
        engine.release_sessions();
        engine.place_sessions();
        for warning in warnings {
            eprintln!("stardustd: {warning}");
            engine.event(None, None, EventKind::Fault, &warning);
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
        }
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
        for job in self.jobs.values() {
            job.cancel.cancel();
        }
        for clone in self.clones.values() {
            clone.cancel();
        }
        self.sessions.cancel_all();
        let ids: Vec<_> = self.records.keys().copied().collect();
        for id in ids {
            self.fail_running(id);
        }
        self.settle();
        let limit = Instant::now() + SHUTDOWN_LIMIT;
        while !(self.jobs.is_empty()
            && self.delivering.is_empty()
            && self.discarding.is_empty()
            && self.clones.is_empty()
            && !self.sessions.busy())
        {
            match timeout_at(limit, rx.recv()).await {
                Ok(Some(msg)) => self.handle(msg),
                _ => {
                    eprintln!("stardustd: quedan tareas sin terminar tras {SHUTDOWN_LIMIT:?}");
                    break;
                }
            }
            self.settle();
        }
        self.save();
        self.notify();
    }

    /// Aplica las consecuencias del último cambio.
    fn settle(&mut self) {
        if std::mem::take(&mut self.urgent) {
            self.schedule();
            // `schedule` solo crea tareas; no corren hasta que el motor cede, ya guardado.
            self.urgent = false;
            self.save();
        }
        let beat = self.waiting_memory || !self.subscribers.is_empty();
        self.tick_at = beat.then(|| self.tick_at.unwrap_or_else(|| Instant::now() + TICK));
    }

    fn on_timer(&mut self) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.tick_at) {
            self.tick_at = None;
            self.subscribers.retain(Outbox::is_open);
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
                let created = result.map_err(|e| format!("{e:#}")).and_then(|repo| {
                    spec.repo = repo;
                    self.create(spec).map_err(|e| format!("{e:#}"))
                });
                respond.send(created.map(|workflow| Reply::Created { workflow }));
            }
            Msg::Pinned { workflow, result } => self.pinned(workflow, result),
            Msg::Progress { key, attempt, batch } => self.progress(&key, attempt, batch),
            Msg::Finished { key, attempt, result } => self.finished(key, attempt, result),
            Msg::Delivered { key, respond, result } => self.delivered(key, respond, result),
            Msg::Backends { result } => {
                let result = result.map_err(|e| format!("{e:#}"));
                for respond in self.backends_waiting.drain(..) {
                    respond.send(result.clone().map(|backends| Reply::Backends { backends }));
                }
                self.backends = result.ok().map(|b| (Instant::now(), b));
            }
            Msg::Models { backend, result } => {
                let result = result.map_err(|e| format!("{e:#}"));
                for respond in self.models_waiting.remove(&backend).unwrap_or_default() {
                    respond.send(result.clone().map(|models| Reply::Models { models }));
                }
                // Un fallo no se guarda: la próxima vez se vuelve a intentar.
                if let Ok(models) = result {
                    self.models.insert(backend, (Instant::now(), models));
                }
            }
            Msg::ProjectChecked { respond, name, result } => {
                self.project_checked(respond, name, result);
            }
            Msg::Clone(msg) => self.clone_msg(msg),
            Msg::Session(msg) => self.session_msg(msg),
            Msg::Wiped { workflow, left } => self.discarded(workflow, &left),
        }
    }

    // --- Órdenes ---

    fn request(&mut self, respond: Responder, command: Command) {
        if self.stopping {
            return respond.send(Err("el daemon se está apagando".into()));
        }
        // Las órdenes que esperan a git se quedan con `respond`; el resto contesta aquí.
        let done = match command {
            Command::Subscribe => {
                let state = self.state();
                if let Some(outbox) = respond.outbox()
                    && !self.subscribers.iter().any(|s| s.same(outbox))
                {
                    self.subscribers.push(outbox.clone());
                }
                return respond.send(Ok(state));
            }
            Command::Create { spec } => return self.check(respond, spec),
            Command::Approve { workflow, node, commit } => {
                return self.approve(respond, workflow, node, &commit);
            }
            Command::ReadLog { workflow, node, start, count } => {
                return self.read_log(respond, workflow, node, start, count);
            }
            Command::ReadDiff { workflow, node } => return self.read_diff(respond, workflow, node),
            Command::Discard { workflow } => return self.discard(respond, workflow),
            Command::Backends => return self.list_backends(respond),
            Command::Models { backend } => return self.list_models(respond, backend),
            Command::ReadIssue { repo, number } => return self.read_issue(respond, repo, number),
            Command::CreateProject { name, repo } => {
                return self.create_project(respond, name, repo);
            }
            Command::CloneProject { name, source, dest } => {
                return self.clone_project(respond, name, &source, dest);
            }
            Command::Branches { place } => return self.read_branches(respond, place),
            Command::OpenSession { place, base, engine, text } => {
                return self.open_session(respond, (place, base), engine, text);
            }
            Command::ReadSessionDiff { session } => return self.session_diff(respond, session),
            Command::Deliver { session, commit, delivery } => {
                return self.deliver_session(respond, session, &commit, delivery);
            }
            Command::CloseSession { session } => return self.close_session(respond, session),
            Command::ReadConversation { session } => {
                let reply = self.conversation(session).map_err(|e| format!("{e:#}"));
                return respond.send(reply);
            }
            Command::CancelClone { dest } => self.cancel_clone(&dest),
            Command::RenameProject { project, name } => self.rename_project(project, &name),
            Command::RemoveProject { project } => self.remove_project(project),
            Command::Say { session, text } => self.say(session, text),
            Command::Interrupt { session } => self.interrupt(session),
            Command::Answer { workflow, node, text } => self.answer(workflow, node, text),
            Command::Reject { workflow, node, reason } => self.reject(workflow, node, reason),
            Command::Retry { workflow, node } => self.retry(workflow, node),
            Command::Cancel { workflow } => self.cancel(workflow),
            Command::Directive { workflow, node, text } => self.directive(workflow, node, text),
            Command::SetRunning { running } => {
                if self.running != running {
                    self.running = running;
                    let text = if running { "ejecución reanudada" } else { "ejecución en pausa" };
                    self.event(None, None, EventKind::System, text);
                    self.urgent = true;
                }
                Ok(())
            }
            Command::Shutdown => {
                self.stopping = true;
                Ok(())
            }
        };
        respond.send(done.map(|()| Reply::Done).map_err(|e| format!("{e:#}")));
    }

    fn check(&self, respond: Responder, spec: WorkflowSpec) {
        if let Err(e) = check_limits(&spec) {
            return respond.send(Err(format!("{e:#}")));
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let target = Target { repo: spec.repo.clone(), base: spec.base_branch.clone() };
            let result = guard(limited(READ_LIMIT, "abrir el repositorio", async move {
                let repo =
                    target.repo.canonicalize().context("no se puede abrir el repositorio")?;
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
        // Una sola comprobación en curso, la pidan cuantos la pidan.
        if self.backends_waiting.len() > 1 {
            return;
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { Ok(backend.backends().await) };
            let result = guard(limited(READ_LIMIT, "comprobar las herramientas", work)).await;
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
            let result = guard(limited(MODELS_LIMIT, "leer los modelos", work)).await;
            let _ = tx.send(Msg::Models { backend: tool, result }).await;
        });
    }

    fn read_issue(&self, respond: Responder, repo: PathBuf, number: u64) {
        let backend = self.backend.clone();
        spawn_local(async move {
            let work = async {
                if !repo.is_absolute() {
                    bail!("la ruta del repositorio debe ser absoluta");
                }
                let repo = repo.canonicalize().context("no se puede abrir el repositorio")?;
                backend.read_issue(&repo, number).await
            };
            let issue = limited(READ_LIMIT, "leer la issue", work).await;
            respond.send(
                issue
                    .map(|i| Reply::Issue {
                        title: clip(&i.title, 300),
                        body: clip(&i.body, MAX_ISSUE_BYTES),
                        url: clip(&i.url, 500),
                    })
                    .map_err(|e| format!("{e:#}")),
            );
        });
    }

    fn create(&mut self, spec: WorkflowSpec) -> Result<WorkflowId> {
        let active = |r: &&Record| r.workflow.status() != WorkflowStatus::Completed;
        if self.records.values().filter(active).count() >= MAX_ACTIVE_WORKFLOWS {
            bail!("hay demasiados workflows sin terminar");
        }
        // Si se perdió la base de datos, no reutiliza el número (ni la rama) de otro workflow.
        while self.worktrees(WorkflowId(self.next_workflow)).exists() {
            self.next_workflow += 1;
        }
        let id = WorkflowId(self.next_workflow);
        let workflow = Workflow::new(id, spec, now_ms())?;
        self.next_workflow += 1;
        let name = workflow.spec.name.clone();
        let record = Record {
            workflow,
            base: None,
            node_bases: BTreeMap::new(),
            logs: BTreeMap::new(),
            asked: BTreeMap::new(),
            discarding: false,
        };
        self.records.insert(id, record);
        self.event(Some(id), None, EventKind::Spawn, &format!("workflow creado: {name}"));
        self.touch(id);
        Ok(id)
    }

    fn approve(&mut self, respond: Responder, id: WorkflowId, node: NodeId, seen: &str) {
        match self.try_approve(id, &node, seen) {
            Err(e) => respond.send(Err(format!("{e:#}"))),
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

    /// Devuelve lo que hay que entregar, o `None` si bastaba con registrar la aprobación.
    fn try_approve(
        &mut self,
        id: WorkflowId,
        node: &NodeId,
        seen: &str,
    ) -> Result<Option<Shipment>> {
        self.ensure_free(id)?;
        let record = self.record(id)?;
        let wf = &mut record.workflow;
        let gate = wf.node(node)?;
        if gate.status != NodeStatus::Checkpoint {
            bail!("{node} no está esperando aprobación");
        }
        if gate.commit.as_deref() != Some(seen) {
            bail!("el contenido de {node} ha cambiado desde que lo revisaste; vuelve a revisarlo");
        }
        if wf.delivers_on_approve(node) {
            let (title, body) = match wf.spec.delivery {
                Delivery::Merge => {
                    (format!("Merge {id}: {}", visible_line(&wf.spec.name)), String::new())
                }
                Delivery::PullRequest => (delivery::title(wf), delivery::body(wf, node)),
            };
            return Ok(Some(Shipment {
                target: target(wf),
                delivery: wf.spec.delivery,
                base: record.base.clone().context("el workflow no tiene commit de partida")?,
                commit: seen.to_owned(),
                branch: delivery::branch(id, &wf.spec.name),
                title,
                body,
            }));
        }
        wf.approve(node, now_ms())?;
        self.event(Some(id), Some(node), EventKind::Gate, "aprobado");
        self.touch(id);
        Ok(None)
    }

    fn delivered(&mut self, (id, node): Key, respond: Responder, result: Result<String>) {
        self.delivering.remove(&id);
        let result = result.and_then(|what| {
            let wf = &mut self.record(id)?.workflow;
            wf.approve(&node, now_ms())?;
            let what = clip(&visible_line(&what), 500);
            wf.delivered = Some(what.clone());
            Ok(match wf.spec.delivery {
                Delivery::Merge => format!("fusionado en {}: {what}", wf.spec.base_branch),
                Delivery::PullRequest => format!("pull request abierto: {what}"),
            })
        });
        match result {
            Ok(text) => {
                self.event(Some(id), Some(&node), EventKind::Merged, &text);
                self.touch(id);
                self.clean_up(id);
                respond.send(Ok(Reply::Done));
            }
            Err(e) => {
                let text = clip(&format!("no se pudo entregar: {e:#}"), MAX_TEXT_BYTES);
                self.event(Some(id), Some(&node), EventKind::Fault, &text);
                self.touch(id);
                respond.send(Err(text));
            }
        }
    }

    fn reject(&mut self, id: WorkflowId, node: NodeId, reason: String) -> Result<()> {
        check_text(&reason)?;
        self.ensure_free(id)?;
        self.record(id)?.workflow.reject(&node, reason.clone(), now_ms())?;
        self.event(Some(id), Some(&node), EventKind::Gate, &format!("rechazado: {reason}"));
        self.touch(id);
        Ok(())
    }

    fn retry(&mut self, id: WorkflowId, node: NodeId) -> Result<()> {
        self.requeue(id, &node)?;
        self.event(Some(id), Some(&node), EventKind::Retry, "de nuevo en cola");
        Ok(())
    }

    /// Responder y reintentar son un solo paso: la segunda respuesta ya no encuentra preguntas.
    fn answer(&mut self, id: WorkflowId, node: NodeId, text: String) -> Result<()> {
        check_text(&text)?;
        let n = self.record(id)?.workflow.node(&node)?;
        if n.status != NodeStatus::Failed || n.questions.is_empty() {
            bail!("{node} no tiene preguntas pendientes");
        }
        let questions = n.questions.clone();
        self.requeue(id, &node)?;
        let record = self.record(id)?;
        let asked = record.asked.entry(node.clone()).or_default();
        asked.push(questions);
        keep_last(asked, MAX_DIRECTIVES);
        let directives = &mut record.workflow.node_mut(&node)?.directives;
        directives.push(format!("Respuesta a tus preguntas: {text}"));
        keep_last(directives, MAX_DIRECTIVES);
        self.event(Some(id), Some(&node), EventKind::Directive, &format!("respuesta: {text}"));
        Ok(())
    }

    fn requeue(&mut self, id: WorkflowId, node: &NodeId) -> Result<()> {
        self.ensure_free(id)?;
        let record = self.record(id)?;
        // El motivo del rechazo se borra al reintentar: antes pasa a ser una instrucción. Un
        // gate fallido que conserva su commit lo rechazó una persona; si no, falló al prepararse.
        let rejections: Vec<_> = record
            .workflow
            .nodes
            .iter()
            .filter(|n| n.spec.kind == NodeKind::Gate && n.status == NodeStatus::Failed)
            .filter(|n| n.commit.is_some())
            .filter_map(|n| Some((n.spec.id.clone(), n.error.clone()?)))
            .collect();
        let affected = record.workflow.retry(node)?;
        let target = record.workflow.node_mut(node)?;
        if matches!(target.spec.kind, NodeKind::Agent { .. }) {
            for (_, reason) in rejections.into_iter().filter(|(gate, _)| affected.contains(gate)) {
                target.directives.push(format!("La revisión anterior se rechazó: {reason}"));
            }
            keep_last(&mut target.directives, MAX_DIRECTIVES);
        }
        for n in &affected {
            record.node_bases.remove(n);
            record.logs.remove(n);
        }
        // Sin resultados que dependan de ella, la base se vuelve a tomar de la rama.
        let untouched = |n: &stardust_core::Node| {
            matches!(n.status, NodeStatus::Queued | NodeStatus::Failed) && n.commit.is_none()
        };
        if record.workflow.nodes.iter().all(untouched) {
            record.base = None;
        }
        self.touch(id);
        Ok(())
    }

    fn cancel(&mut self, id: WorkflowId) -> Result<()> {
        self.ensure_free(id)?;
        let wf = &mut self.record(id)?.workflow;
        // Lo que está listo pero sin hueco también se para; si no, arrancaría a continuación.
        let ready: Vec<_> =
            wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
        for node in &ready {
            wf.start(node, now_ms())?;
        }
        if !self.stop_nodes(id)? {
            bail!("no hay nada en marcha en {id}");
        }
        Ok(())
    }

    /// Detiene los nodos en marcha. Devuelve si había alguno.
    fn stop_nodes(&mut self, id: WorkflowId) -> Result<bool> {
        let wf = &self.record(id)?.workflow;
        let running: Vec<_> = wf
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Running)
            .map(|n| (n.spec.id.clone(), n.attempt))
            .collect();
        for (node, attempt) in &running {
            self.record(id)?.workflow.fail(node, *attempt, STOPPED.into(), now_ms())?;
            self.event(Some(id), Some(node), EventKind::Cancelled, STOPPED);
            if let Some(job) = self.jobs.get(&(id, node.clone())) {
                job.cancel.cancel();
            }
        }
        self.touch(id);
        Ok(!running.is_empty())
    }

    /// Contesta cuando ya no queda nada: antes hay que esperar a que muera lo que esté en marcha.
    fn discard(&mut self, respond: Responder, id: WorkflowId) {
        if let Some(waiting) = self.discarding.get_mut(&id) {
            return waiting.push(respond);
        }
        if let Err(e) = self.ensure_free(id).and_then(|()| self.stop_nodes(id)) {
            return respond.send(Err(format!("{e:#}")));
        }
        self.records.get_mut(&id).expect("stop_nodes lo ha encontrado").discarding = true;
        self.discarding.insert(id, vec![respond]);
        if !self.has_jobs(id) {
            self.wipe(id);
        }
    }

    fn has_jobs(&self, id: WorkflowId) -> bool {
        self.jobs.keys().any(|(wf, _)| *wf == id)
    }

    /// Borra lo que el workflow tiene en disco. Solo cuando no le queda ninguna tarea viva.
    fn wipe(&self, id: WorkflowId) {
        let wf = &self.records[&id].workflow;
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
            let left = guard(work).await.unwrap_or_else(|e| vec![format!("{e:#}")]);
            let _ = tx.send(Msg::Wiped { workflow: id, left }).await;
        });
    }

    /// Se olvida aunque quede algo sin borrar: el repositorio puede no existir ya.
    fn discarded(&mut self, id: WorkflowId, left: &[String]) {
        let Some(record) = self.records.remove(&id) else { return };
        self.changed.remove(&id);
        self.unsaved.remove(&id);
        self.unsaved_discards.push(id);
        let name = clip(&visible_line(&record.workflow.spec.name), 100);
        // Sin workflow asociado: ya no existe, y el aviso debe verse igualmente.
        if left.is_empty() {
            self.event(None, None, EventKind::System, &format!("{id} descartado: {name}"));
        } else {
            let text = format!("{id} descartado, pero queda sin borrar: {}", left.join("; "));
            eprintln!("stardustd: {text}");
            self.event(None, None, EventKind::Fault, &text);
        }
        self.broadcast(|| ServerMessage::Discarded { workflow: id });
        for respond in self.discarding.remove(&id).unwrap_or_default() {
            respond.send(Ok(Reply::Done));
        }
        self.urgent = true;
    }

    fn directive(&mut self, id: WorkflowId, node: NodeId, text: String) -> Result<()> {
        check_text(&text)?;
        let wf = &mut self.record(id)?.workflow;
        if wf.nodes.iter().map(|n| n.directives.len()).sum::<usize>() >= MAX_WORKFLOW_DIRECTIVES {
            bail!("el workflow ya tiene demasiadas instrucciones");
        }
        let target = wf.node_mut(&node)?;
        if !matches!(target.spec.kind, NodeKind::Agent { .. }) {
            bail!("{node} no es un agente");
        }
        if target.directives.len() >= MAX_DIRECTIVES {
            bail!("{node} ya tiene {MAX_DIRECTIVES} instrucciones");
        }
        target.directives.push(text.clone());
        self.event(Some(id), Some(&node), EventKind::Directive, &text);
        self.touch(id);
        Ok(())
    }

    fn read_log(
        &mut self,
        respond: Responder,
        id: WorkflowId,
        node: NodeId,
        start: u64,
        count: u32,
    ) {
        let found = self.record(id).and_then(|r| {
            let n = r.workflow.node(&node)?;
            let segments = r.logs.get(&node).cloned();
            Ok((n.attempt, n.log_lines, segments))
        });
        let (attempt, total, segments) = match found {
            Ok(found) => found,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        // Los intentos anteriores a la versión 2 no anotaban sus trozos.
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
                    .map_err(|e| format!("{e:#}")),
            );
        });
    }

    fn read_diff(&mut self, respond: Responder, id: WorkflowId, node: NodeId) {
        let range = self.record(id).and_then(|r| {
            let n = r.workflow.node(&node)?;
            let base = if n.spec.kind == NodeKind::Gate {
                r.base.clone()
            } else {
                r.node_bases.get(&node).cloned()
            };
            let (base, commit) =
                base.zip(n.commit.clone()).context("el nodo aún no tiene resultado")?;
            Ok((target(&r.workflow), base, commit))
        });
        let (target, base, commit) = match range {
            Ok(range) => range,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        self.send_diff(respond, target, base, commit);
    }

    fn send_diff(&self, respond: Responder, target: Target, base: String, commit: String) {
        let backend = self.backend.clone();
        spawn_local(async move {
            let diff = backend.diff(&target, &base, &commit, MAX_RAW_BYTES);
            let diff = limited(READ_LIMIT, "leer el diff", diff).await;
            respond.send(
                diff.map(|(text, cut)| {
                    // `from_utf8_lossy` en el runtime puede alargar el texto por encima del tope.
                    let end = text.floor_char_boundary(MAX_RAW_BYTES);
                    Reply::Diff {
                        commit,
                        text: text[..end].to_owned(),
                        truncated: cut || end < text.len(),
                    }
                })
                .map_err(|e| format!("{e:#}")),
            );
        });
    }

    // --- Ejecución ---

    fn schedule(&mut self) {
        self.waiting_memory = false;
        if !self.running || self.stopping {
            return;
        }
        let mut active = self.running_agents().count();
        let dying =
            self.jobs.iter().filter(|(key, job)| !self.is_current(key, job.attempt)).count();
        let max_running = self.config.max_running.saturating_sub(dying);
        let per_node_mb = self.config.per_node_mb;
        let capacity = Capacity {
            max_running,
            available_mb: self.free_mb(),
            reserve_mb: self.config.reserve_mb,
            per_node_mb,
        };
        let candidates = self.records.values().filter(|r| !r.discarding).map(|r| &r.workflow);
        for key in ready_nodes(candidates, capacity) {
            // Un nodo cancelado que aún no ha muerto conserva el worktree que comparte su cadena.
            let path = self.worktree(&self.records[&key.0].workflow, &key.1);
            if self.jobs.contains_key(&key) || self.jobs.values().any(|job| job.path == path) {
                continue;
            }
            if self.records[&key.0].base.is_none() {
                self.pin(key.0);
                continue;
            }
            active += usize::from(self.launch(key, path));
        }
        let waiting = |r: &Record| {
            let wf = &r.workflow;
            wf.nodes.iter().any(|n| n.spec.kind != NodeKind::Gate && wf.is_ready(&n.spec.id))
        };
        self.waiting_memory =
            active < max_running && self.records.values().filter(|r| !r.discarding).any(waiting);
    }

    fn running_agents(&self) -> impl Iterator<Item = &Node> {
        let nodes = self.records.values().flat_map(|r| &r.workflow.nodes);
        nodes.filter(|n| n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate)
    }

    /// Memoria disponible, descontada la que aún tienen que ocupar los agentes recién lanzados,
    /// sean de una sesión o de un workflow.
    fn free_mb(&self) -> u64 {
        let now = now_ms();
        let recent = |n: &&Node| n.started_at.is_some_and(|at| at + WARMUP_MS > now);
        let warming =
            self.running_agents().filter(recent).count() as u64 + self.sessions.warming(now);
        let free = self.backend.memory().available_mb;
        free.saturating_sub(warming * self.config.per_node_mb)
    }

    fn is_current(&self, (id, node): &Key, attempt: u32) -> bool {
        self.records
            .get(id)
            .and_then(|r| r.workflow.node(node).ok())
            .is_some_and(|n| n.attempt == attempt && n.status == NodeStatus::Running)
    }

    /// Todas las raíces parten del mismo commit; se resuelve al lanzar la primera.
    fn pin(&mut self, id: WorkflowId) {
        if !self.pinning.insert(id) {
            return;
        }
        let target = target(&self.records[&id].workflow);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let head = async move { backend.head(&target).await };
            let result = guard(limited(READ_LIMIT, "leer la rama base", head)).await;
            let _ = tx.send(Msg::Pinned { workflow: id, result }).await;
        });
    }

    fn pinned(&mut self, id: WorkflowId, result: Result<String>) {
        self.pinning.remove(&id);
        let Some(record) = self.records.get_mut(&id).filter(|r| !r.discarding) else { return };
        let wf = &mut record.workflow;
        match result {
            Ok(head) => record.base = Some(head),
            Err(e) => {
                let error = clip(&format!("{e:#}"), MAX_TEXT_BYTES);
                let ready: Vec<_> =
                    wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
                for node in ready {
                    let now = now_ms();
                    if let Ok(attempt) = wf.start(&node, now) {
                        let _ = wf.fail(&node, attempt, error.clone(), now);
                    }
                }
                self.event(Some(id), None, EventKind::Fault, &error);
            }
        }
        self.touch(id);
    }

    /// Devuelve si el nodo ocupa hueco.
    fn launch(&mut self, key: Key, path: PathBuf) -> bool {
        let (id, node) = &key;
        let (logs, own_path) = (self.logs(), self.worktrees(*id).join(node.as_str()));
        let record = self.records.get_mut(id).expect("ready_nodes solo da workflows existentes");
        let wf = &mut record.workflow;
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
                    read_only: prompt::is_read_only(n),
                },
                format!(
                    "iniciado con {} {}",
                    engine.backend.label(),
                    engine.model.as_deref().unwrap_or("(modelo predeterminado)")
                ),
            ),
            NodeKind::Command { run, fix } => (
                Work::Command {
                    run: run.clone(),
                    fix: fix.clone().map(|fix| (fix, prompt::fix(wf, n, run))),
                },
                "iniciado".to_owned(),
            ),
            NodeKind::Gate => (Work::Gate, "preparando la revisión".to_owned()),
        };
        let is_gate = matches!(work, Work::Gate);
        let base = record.base.clone().expect("la base se fija antes de lanzar");
        let mut parents: Vec<_> = wf.upstream(node).filter_map(|n| n.commit.clone()).collect();
        if parents.is_empty() {
            parents.push(base.clone());
        }
        let task = Task {
            target: target(wf),
            branch: branch(*id, node),
            reuse: chain_head(wf, node) != node,
            stale: (own_path != path && own_path.exists()).then_some(own_path),
            parents,
            base,
            name: n.spec.name.clone(),
            message: format!("{id} {node}: {}", visible_line(&n.spec.name)),
            work,
            run_name: run_name(*id, node, attempt),
            logs,
            limits: self.config.limits,
            git_limit: self.config.git_limit,
            path: path.clone(),
        };
        self.event(Some(*id), Some(node), EventKind::Started, &format!("{what} ({attempt})"));
        self.touch(*id);

        let cancel = CancellationToken::new();
        let job = Job { attempt, cancel: cancel.clone(), path, tool_events: 0 };
        self.jobs.insert(key.clone(), job);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = execute(backend, task, attempt, key.clone(), tx.clone(), cancel);
            let result = guard(work).await;
            let _ = tx.send(Msg::Finished { key, attempt, result }).await;
        });
        !is_gate
    }

    fn progress(&mut self, key: &Key, attempt: u32, batch: Batch) {
        let now = now_ms();
        let Some(record) = self.records.get_mut(&key.0) else { return };
        // Un intento cancelado puede seguir emitiendo hasta que muere.
        let Ok(node) = record.workflow.running_mut(&key.1, attempt) else { return };
        let segments = record.logs.entry(key.1.clone()).or_default();
        segments.extend(batch.segment);
        if let Some((lines, last)) = batch.log_lines.zip(segments.last_mut()) {
            last.lines = lines;
        }
        node.log_lines = segments.iter().map(|s| s.lines + u64::from(s.title.is_some())).sum();
        if let Some((tokens, cost_usd)) = batch.usage {
            (node.tokens, node.cost_usd) = (tokens, cost_usd);
        }
        let mut messages = vec![];
        for step in batch.steps {
            match step {
                RunEvent::StepStarted { id, tool, detail } => {
                    messages.push(format!("{tool}: {detail}"));
                    if node.steps.len() >= MAX_STEPS {
                        node.steps.remove(0);
                    }
                    node.steps.push(ToolStep {
                        id,
                        tool,
                        detail,
                        status: StepStatus::Running,
                        started_at: now,
                        ended_at: None,
                    });
                }
                RunEvent::StepEnded { id, status } => {
                    if let Some(step) = node.steps.iter_mut().rev().find(|s| s.id == id) {
                        (step.status, step.ended_at) = (status, Some(now));
                    }
                }
                _ => {}
            }
        }
        if batch.omitted {
            messages.push("demasiadas llamadas seguidas: algunas no se muestran".into());
        }
        for message in messages {
            let Some(job) = self.jobs.get_mut(key) else { break };
            job.tool_events += 1;
            let message = match job.tool_events.cmp(&MAX_TOOL_EVENTS) {
                Ordering::Less => &message,
                Ordering::Equal => "demasiadas llamadas: las siguientes solo salen en el nodo",
                Ordering::Greater => break,
            };
            self.event(Some(key.0), Some(&key.1), EventKind::Tool, message);
        }
        self.touch_softly(key.0);
    }

    fn finished(&mut self, key: Key, attempt: u32, result: Result<Finish>) {
        self.jobs.remove(&key);
        // Aunque el resultado se descarte, ha quedado un hueco libre.
        self.urgent = true;
        if self.discarding.contains_key(&key.0) && !self.has_jobs(key.0) {
            self.wipe(key.0);
        }
        if !self.is_current(&key, attempt) {
            return;
        }
        let (id, node) = key;
        let now = now_ms();
        let Ok(record) = self.record(id) else { return };
        let wf = &mut record.workflow;
        let result = match result {
            Ok(Finish::Asks(questions)) => {
                let questions: Vec<_> = questions
                    .iter()
                    .filter(|q| !q.trim().is_empty())
                    .take(MAX_QUESTIONS)
                    .map(|q| clip(q, MAX_QUESTION_BYTES))
                    .collect();
                if questions.is_empty() {
                    Err(anyhow!("el agente se detuvo a preguntar, pero sin preguntas"))
                } else {
                    let more = match questions.len() {
                        1 => String::new(),
                        n => format!(" (y {} más)", n - 1),
                    };
                    let text = format!("necesita que decidas: {}{more}", clip(&questions[0], 300));
                    let _ = wf.ask(&node, attempt, questions, now);
                    Ok((EventKind::Gate, text))
                }
            }
            Ok(Finish::Done { base, commit, diff, summary }) => {
                let summary = clip(&summary, MAX_SUMMARY_BYTES);
                let _ = wf.finish(&node, attempt, commit, diff, summary, now);
                let review = wf.node(&node).is_ok_and(|n| n.status == NodeStatus::Checkpoint);
                record.node_bases.insert(node.clone(), base);
                Ok(if review {
                    (EventKind::Gate, "esperando aprobación".to_owned())
                } else {
                    (EventKind::Handoff, "terminado".to_owned())
                })
            }
            Err(e) => Err(e),
        };
        let (kind, text) = result.unwrap_or_else(|e| {
            let error = clip(&format!("{e:#}"), MAX_TEXT_BYTES);
            if let Ok(record) = self.record(id) {
                let _ = record.workflow.fail(&node, attempt, error.clone(), now);
            }
            (EventKind::Fault, error)
        });
        self.event(Some(id), Some(&node), kind, &text);
        self.touch(id);
    }

    fn fail_running(&mut self, id: WorkflowId) {
        let Ok(record) = self.record(id) else { return };
        let lost = record.workflow.recover(now_ms());
        for node in &lost {
            self.event(Some(id), Some(node), EventKind::Fault, "interrumpido por el daemon");
        }
        if !lost.is_empty() {
            self.touch(id);
        }
    }

    /// Tras la entrega, elimina los worktrees y ramas cuyo trabajo ya ha salido: los gates de
    /// salida y sus antecesores. Las ramas laterales sin entregar se conservan.
    fn clean_up(&self, id: WorkflowId) {
        let wf = &self.records[&id].workflow;
        let root = self.worktrees(id);
        if wf.status() != WorkflowStatus::Completed || !root.exists() {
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
                if let Err(e) = limited(limit, "eliminar el worktree", work).await {
                    eprintln!("stardustd: {}: {e:#}", path.display());
                }
            }
            // Falla, a propósito, si queda algo dentro.
            let _ = fs::remove_dir(root);
        });
    }

    /// Worktree y rama de cada nodo, en el orden en que se pueden borrar.
    fn owned(&self, wf: &Workflow, mut nodes: Vec<&NodeId>) -> Vec<(PathBuf, String)> {
        nodes.sort_unstable();
        nodes.dedup();
        // Primero los dueños de un worktree: puede estar en la rama de cualquiera de su cadena, y
        // git no borra una rama en uso.
        nodes.sort_by_key(|n| chain_head(wf, n) != *n);
        let root = self.worktrees(wf.id);
        nodes.into_iter().map(|n| (root.join(n.as_str()), branch(wf.id, n))).collect()
    }

    // --- Estado, avisos y persistencia ---

    fn record(&mut self, id: WorkflowId) -> Result<&mut Record> {
        self.records.get_mut(&id).ok_or_else(|| anyhow!("no existe {id}"))
    }

    /// Ni entregándose ni descartándose.
    fn ensure_free(&self, id: WorkflowId) -> Result<()> {
        if self.discarding.contains_key(&id) {
            bail!("{id} se está descartando");
        }
        if self.delivering.contains(&id) {
            bail!("ya hay una entrega de {id} en curso");
        }
        Ok(())
    }

    fn worktrees(&self, id: WorkflowId) -> PathBuf {
        self.config.data_dir.join("worktrees").join(format!("wf-{}", id.0))
    }

    /// Un worktree por cadena de nodos: el de su primer nodo.
    fn worktree(&self, wf: &Workflow, node: &NodeId) -> PathBuf {
        self.worktrees(wf.id).join(chain_head(wf, node).as_str())
    }

    fn logs(&self) -> PathBuf {
        self.config.data_dir.join("logs")
    }

    fn touch(&mut self, id: WorkflowId) {
        self.touch_softly(id);
        self.urgent = true;
    }

    fn touch_softly(&mut self, id: WorkflowId) {
        self.changed.insert(id);
        self.unsaved.insert(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn event(&mut self, wf: Option<WorkflowId>, node: Option<&NodeId>, kind: EventKind, msg: &str) {
        let event = Event {
            seq: self.next_event,
            at: now_ms(),
            workflow: wf,
            node: node.cloned(),
            kind,
            message: clip(&visible_line(&clip(msg, 500)), 1000),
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
        }
    }

    fn notify(&mut self) {
        self.notify_at = None;
        let mut changed: Vec<_> = self.changed.drain().collect();
        if self.subscribers.is_empty() {
            return;
        }
        changed.sort_unstable();
        for id in changed {
            let workflow = fit(&self.records[&id].workflow).0;
            self.broadcast(|| ServerMessage::Workflow { workflow });
        }
        let system = self.system();
        self.broadcast(|| ServerMessage::System { system });
    }

    /// Si falla (disco lleno, por ejemplo), lo pendiente se conserva y se reintenta.
    fn save(&mut self) {
        self.save_at = None;
        self.save_sessions();
        // Todo otro cambio persistente toca un workflow o genera un evento.
        if self.unsaved.is_empty() && self.unsaved_events.is_empty() {
            return;
        }
        let records = self.unsaved.iter().filter_map(|id| self.records.get(id));
        let discards = &self.unsaved_discards;
        match self.store.save(records, discards, &self.unsaved_events, self.running) {
            Ok(()) => {
                self.unsaved.clear();
                self.unsaved_discards.clear();
                self.unsaved_events.clear();
            }
            Err(e) => {
                eprintln!("stardustd: no se pudo guardar el estado: {e:#}");
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }

    fn save_sessions(&mut self) {
        let sessions = &mut self.sessions;
        if sessions.unsaved.is_empty() && sessions.removed.is_empty() {
            return;
        }
        let records = sessions.unsaved.iter().filter_map(|id| sessions.record(*id));
        match self.store.save_sessions(records, &sessions.removed) {
            Ok(()) => {
                sessions.unsaved.clear();
                sessions.removed.clear();
            }
            Err(e) => {
                eprintln!("stardustd: no se pudieron guardar las sesiones: {e:#}");
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }

    fn system(&self) -> System {
        let memory = self.backend.memory();
        let running_nodes = self
            .records
            .values()
            .flat_map(|r| &r.workflow.nodes)
            .filter(|n| n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate)
            .count();
        System {
            running: self.running,
            running_nodes: running_nodes as u32,
            max_running: self.config.max_running as u32,
            available_mb: memory.available_mb,
            total_mb: memory.total_mb,
        }
    }

    /// Estado inicial de un cliente. Si no cabe en una línea, se omiten los workflows
    /// terminados más antiguos y, en último caso, los activos más antiguos.
    fn state(&self) -> Reply {
        let events: Vec<_> = self.recent.iter().cloned().collect();
        let mut order: Vec<_> = self.records.values().map(|r| &r.workflow).collect();
        order.sort_by_key(|w| (w.status() == WorkflowStatus::Completed, Reverse(w.id)));
        let sessions = self.sessions.list();
        let projects: Vec<_> = self.projects.values().cloned().collect();
        let fixed = json_len(&events) + json_len(&sessions) + json_len(&projects);
        let mut left = MAX_STATE_BYTES.saturating_sub(fixed);
        let mut workflows = vec![];
        for wf in order {
            let (wf, len) = fit(wf);
            if len > left {
                break;
            }
            left -= len;
            workflows.push(wf);
        }
        workflows.sort_by_key(|w| w.id);
        Reply::State { workflows, events, system: self.system(), sessions, projects }
    }
}

/// Devuelve lo que no ha podido borrar. `limit` es para todo: con git colgado no se espera por
/// cada rama.
async fn remove_branches<B: Backend>(
    backend: &B,
    target: &Target,
    owned: &[(PathBuf, String)],
    limit: Duration,
) -> Vec<String> {
    let started = Instant::now();
    let (mut kept, mut cause) = (vec![], None);
    for (path, branch) in owned {
        let rest = limit.saturating_sub(started.elapsed());
        let work = backend.remove(target, path, branch);
        if let Err(e) = limited(rest, "eliminar el worktree", work).await {
            kept.push(branch.as_str());
            cause.get_or_insert(e);
        }
    }
    let describe = |e| format!("ramas {} en {}: {e:#}", kept.join(", "), target.repo.display());
    cause.map(describe).into_iter().collect()
}

/// Borra los worktrees que git no haya podido quitar y los logs. Devuelve lo que queda.
fn remove_files(root: &Path, logs: &Path, prefix: &str) -> Vec<String> {
    let mut left = vec![];
    let mut check = |path: &Path, result: io::Result<()>| match result {
        Err(e) if e.kind() != ErrorKind::NotFound => left.push(format!("{}: {e}", path.display())),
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
    match s.delivery {
        Delivery::Merge => {
            let merge = backend.merge(&s.target, &s.base, &s.commit, &s.title);
            limited(git_limit, "fusionar", merge).await
        }
        Delivery::PullRequest => {
            let request = PullRequest {
                commit: &s.commit,
                branch: &s.branch,
                base: &s.target.base,
                expected_base: &s.base,
                title: &s.title,
                body: &s.body,
            };
            let open = backend.open_pull_request(&s.target, request);
            limited(GITHUB_LIMIT, "abrir el pull request", open).await
        }
    }
}

/// Lee un log formado por varios ficheros como si fuera uno.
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
        // Lo que falte aún se está escribiendo: seguir descolocaría las líneas.
        if short {
            break;
        }
    }
    Ok(lines)
}

/// Primer nodo de la cadena en la que cada uno es el único sucesor de su único predecesor. Toda
/// la cadena comparte worktree: nunca hay dos de sus nodos a la vez.
fn chain_head<'a>(wf: &'a Workflow, node: &'a NodeId) -> &'a NodeId {
    let mut head = node;
    loop {
        let mut incoming = wf.spec.edges.iter().filter(|e| e.to == *head);
        let (Some(edge), None) = (incoming.next(), incoming.next()) else { return head };
        if wf.spec.edges.iter().filter(|e| e.from == edge.from).count() != 1 {
            return head;
        }
        head = &edge.from;
    }
}

fn run_name(id: WorkflowId, node: &NodeId, attempt: u32) -> String {
    format!("wf{}-{node}-{attempt}", id.0)
}

fn keep_last<T>(items: &mut Vec<T>, max: usize) {
    items.drain(..items.len().saturating_sub(max));
}

/// Convierte un pánico en error: si no, el nodo quedaría en marcha para siempre.
async fn guard<T: 'static>(work: impl Future<Output = Result<T>> + 'static) -> Result<T> {
    spawn_local(work).await.unwrap_or_else(|e| Err(anyhow!("fallo interno: {e}")))
}

fn target(wf: &Workflow) -> Target {
    Target { repo: wf.spec.repo.clone(), base: wf.spec.base_branch.clone() }
}

fn branch(id: WorkflowId, node: &NodeId) -> String {
    format!("stardust/wf-{}/{node}", id.0)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        bail!("el texto debe tener entre 1 y {MAX_TEXT_BYTES} bytes");
    }
    Ok(())
}

fn check_limits(spec: &WorkflowSpec) -> Result<()> {
    spec.validate()?;
    for node in &spec.nodes {
        let text = match &node.kind {
            NodeKind::Agent { prompt, .. } => prompt,
            NodeKind::Command { run, .. } => {
                if run.chars().any(is_deceptive) {
                    bail!("la orden de {} contiene caracteres invisibles", node.id);
                }
                run
            }
            NodeKind::Gate => continue,
        };
        if text.len() > MAX_PROMPT_BYTES {
            bail!("el texto de {} supera {MAX_PROMPT_BYTES} bytes", node.id);
        }
    }
    if json_len(spec) > MAX_SPEC_BYTES {
        bail!("el workflow supera {MAX_SPEC_BYTES} bytes");
    }
    Ok(())
}

fn json_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

/// Copia que cabe en una línea del protocolo, con su tamaño. Solo un workflow enorme pierde
/// detalle: primero las llamadas a herramientas y luego el final de los textos.
fn fit(wf: &Workflow) -> (Workflow, usize) {
    let mut copy = wf.clone();
    let mut len = json_len(&copy);
    if len > MAX_STATE_BYTES / 2 {
        copy.nodes.iter_mut().for_each(|n| n.steps.clear());
        len = json_len(&copy);
    }
    if len > MAX_STATE_BYTES / 2 {
        for n in &mut copy.nodes {
            n.summary = clip(&n.summary, 500);
            n.questions.iter_mut().for_each(|q| *q = clip(q, 200));
            n.error = n.error.as_deref().map(|e| clip(e, 500));
        }
        len = json_len(&copy);
    }
    (copy, len)
}

/// Si no caben todas, devuelve menos: el cliente sigue pidiendo desde `start + lines.len()`.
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
