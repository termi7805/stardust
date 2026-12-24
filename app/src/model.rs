//! Estado único de la app: lo que cuenta el daemon más lo que la persona está mirando.
//!
//! No depende de la ventana. Cada método apunta en `changes` qué partes han cambiado para que
//! solo se repinten las vistas afectadas.

use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::{HashMap, VecDeque},
    ops::{BitOr, BitOrAssign, Range},
    path::{Path, PathBuf},
    rc::Rc,
};

use stardust_core::{
    Attention, Backend, Conversation, Delivery, Engine, Entry, Event, FixLoop, Node, NodeId,
    NodeKind, NodeStatus, Place, Project, ProjectId, Session, SessionId, SessionStatus, Update,
    Workflow, WorkflowId, WorkflowStatus,
    protocol::{BackendInfo, Branch, CloneStage, Command, ModelInfo, Reply, ServerMessage, System},
};

use crate::{
    client::{Incoming, Link, SUBSCRIBE_ID, Status},
    diff::DiffText,
    log::LogStore,
    text::{clean, clean_block, reveal},
};

mod clone;

pub use clone::Cloning;

pub const MAX_EVENTS: usize = 1000;
const NAME_CHARS: usize = 200;
const LINE_CHARS: usize = 400;
const BLOCK_CHARS: usize = 8000;

pub type NodeKey = (WorkflowId, NodeId);

/// Partes del estado que han cambiado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes(u16);

impl Changes {
    pub const WORKFLOWS: Self = Self(1);
    pub const EVENTS: Self = Self(1 << 1);
    pub const SYSTEM: Self = Self(1 << 2);
    pub const STATUS: Self = Self(1 << 3);
    pub const VIEW: Self = Self(1 << 4);
    pub const DIFF: Self = Self(1 << 5);
    pub const LOG: Self = Self(1 << 6);
    pub const NOTICE: Self = Self(1 << 7);
    /// Solo la memoria libre: llega cada pocos segundos y no la usa casi nadie.
    pub const MEMORY: Self = Self(1 << 10);
    /// Ha pasado un segundo con algo en marcha: cambian las duraciones.
    pub const CLOCK: Self = Self(1 << 9);

    pub const SESSIONS: Self = Self(1 << 11);
    pub const PROJECTS: Self = Self(1 << 13);
    /// Lo hablado en la sesión abierta.
    pub const TALK: Self = Self(1 << 12);

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Changes {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Changes {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Bienvenida a pantalla completa, solo al abrir la app.
    Welcome,
    /// Empezar algo: nada del trabajo en curso.
    Home,
    /// Lo que espera a la persona, lo que está en marcha y lo terminado.
    Work,
    /// Una fase del job abierto.
    Job(Tab),
    /// Las fases del job abierto como grafo.
    Graph,
    Session(SessionId),
    NewSession,
    /// La página de un proyecto, con sus sesiones.
    Project(ProjectId),
    NewProject,
    /// Las cuentas de los agentes y el servicio.
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Summary,
    Activity,
    Log,
    Changes,
}

/// Los workflows, según lo que piden a la persona.
pub struct Groups<'a> {
    pub needs: Vec<(&'a Workflow, Attention)>,
    pub running: Vec<&'a Workflow>,
    /// Primero lo último que terminó.
    pub done: Vec<&'a Workflow>,
}

pub enum DiffState {
    Loading,
    Ready {
        text: Rc<RefCell<DiffText>>,
        truncated: bool,
    },
    Failed(String),
    /// El nodo ya tiene otro commit: lo que se vio no vale para decidir.
    Outdated,
}

pub struct Diff {
    pub node: NodeKey,
    /// Commit que tenía el nodo al pedirlo; es el único que se puede aprobar con este diff.
    pub commit: String,
    pub state: DiffState,
    /// La persona acepta decidir con un diff recortado.
    pub accept_truncated: bool,
}

/// Commit, sus cambios y si están recortados.
pub type Shown = (String, Rc<RefCell<DiffText>>, bool);

/// La sesión que se está viendo.
pub struct Open {
    pub id: SessionId,
    /// `None` mientras se lee.
    pub conversation: Option<Conversation>,
    /// Los cambios que se enseñan y su commit: solo se entrega lo que se ha visto.
    pub diff: Option<Shown>,
    /// Commit cuyo diff se ha pedido.
    reading: Option<String>,
}

/// Qué falta para poder aprobar el gate cuyo diff se está mostrando.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    /// No hay un gate pendiente en pantalla.
    None,
    NeedsDiff,
    NeedsAccept,
    Offline,
    Sent,
    Ready {
        node: NodeKey,
        commit: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Create {
    #[default]
    Idle,
    Sending,
    Failed(String),
    Created,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub error: bool,
    pub text: String,
}

enum Pending {
    Approve {
        node: NodeKey,
    },
    Diff {
        node: NodeKey,
        commit: String,
    },
    Log {
        source: (NodeKey, u32),
        start: u64,
    },
    Answer {
        node: NodeKey,
    },
    Discard {
        workflow: WorkflowId,
    },
    /// Solo se cuenta si falla.
    Quiet,
    CreateProject,
    CloneProject,
    CancelClone,
    Branches {
        place: Place,
    },
    OpenSession,
    Backends,
    Models {
        backend: Backend,
    },
    Conversation {
        session: SessionId,
    },
    Say {
        session: SessionId,
        text: String,
        /// Entradas que tenía la conversación al enviarlo.
        after: u64,
    },
    SessionDiff {
        session: SessionId,
        commit: String,
    },
    /// Orden sin más seguimiento; el texto se muestra si se acepta.
    Action(String),
}

/// Los modelos de un agente, que los dice su herramienta.
pub enum Offer {
    Reading,
    Ready(Vec<ModelInfo>),
    Failed(String),
}

struct Unsure {
    session: SessionId,
    text: String,
    /// Cuántas entradas tenía la conversación: si llegó, está después.
    after: u64,
}

/// Las ramas del sitio donde se abriría una sesión.
pub struct Branches {
    pub place: Place,
    pub current: Option<String>,
    pub list: Vec<Branch>,
    /// Se están leyendo, o por qué no se pudo.
    pub note: Option<String>,
}

pub struct Model {
    link: Link,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    changes: Changes,
    pub status: Status,
    /// Ordenados por id.
    pub workflows: Vec<Workflow>,
    pub events: VecDeque<Event>,
    pub system: Option<System>,
    /// Ordenados por id.
    pub projects: Vec<Project>,
    /// Ordenadas por id.
    pub sessions: Vec<Session>,
    /// Qué agentes se pueden usar. `None` mientras no se sepa.
    pub backends: Option<Vec<BackendInfo>>,
    /// Los de cada agente por el que se ha preguntado.
    pub models: HashMap<Backend, Offer>,
    pub branches: Option<Branches>,
    pub open: Option<Open>,
    /// Se está abriendo una sesión, o por qué no se pudo.
    pub starting: Create,
    /// Lo mismo con un proyecto.
    pub creating: Create,
    pub cloning: Option<Cloning>,
    /// Mensaje que no llegó: vuelve a la caja de texto de su sesión.
    pub unsent: Vec<(SessionId, String)>,
    /// Enviados justo antes de un corte: sabremos si llegaron al releer la conversación.
    unsure: Vec<Unsure>,
    /// De esos, los que sí llegaron: si siguen en la caja, sobran.
    pub arrived: Vec<(SessionId, String)>,
    pub view: View,
    pub active: Option<WorkflowId>,
    pub selected: Option<NodeKey>,
    /// La selección sigue a la fase actual hasta que la persona elige otra.
    follow: bool,
    pub diff: Option<Diff>,
    /// Aprobaciones enviadas y aún sin reflejar en el estado.
    approving: Vec<(NodeKey, String)>,
    pub log: LogStore,
    /// Preguntas ya contestadas y aún sin reflejar en el estado.
    answering: Vec<NodeKey>,
    pub notice: Option<Notice>,
    /// Job que se ha pedido descartar y falta confirmarlo.
    pub confirming: Option<WorkflowId>,
    /// Descartes enviados y aún sin reflejar en el estado.
    discarding: Vec<WorkflowId>,
}

impl Model {
    pub fn new(link: Link) -> Self {
        Self {
            link,
            next_id: SUBSCRIBE_ID + 1,
            pending: HashMap::new(),
            changes: Changes::default(),
            status: Status::Connecting,
            workflows: vec![],
            events: VecDeque::new(),
            system: None,
            projects: vec![],
            sessions: vec![],
            open: None,
            starting: Create::Idle,
            creating: Create::Idle,
            cloning: None,
            backends: None,
            models: HashMap::new(),
            branches: None,
            unsent: vec![],
            unsure: vec![],
            arrived: vec![],
            view: View::Welcome,
            active: None,
            selected: None,
            follow: true,
            diff: None,
            approving: vec![],
            log: LogStore::default(),
            answering: vec![],
            notice: None,
            confirming: None,
            discarding: vec![],
        }
    }

    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    // --- Consultas ---

    pub fn workflow(&self, id: WorkflowId) -> Option<&Workflow> {
        self.workflows.iter().find(|w| w.id == id)
    }

    pub fn node(&self, key: &NodeKey) -> Option<&Node> {
        self.workflow(key.0)?.node(&key.1).ok()
    }

    pub fn active_workflow(&self) -> Option<&Workflow> {
        self.workflow(self.active?)
    }

    /// El nodo seleccionado y su workflow.
    pub fn selection(&self) -> Option<(&Workflow, &Node)> {
        let (id, node) = self.selected.as_ref()?;
        let workflow = self.workflow(*id)?;
        Some((workflow, workflow.node(node).ok()?))
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// Las de un proyecto, o las independientes; primero la última.
    pub fn sessions_of(&self, project: Option<ProjectId>) -> impl Iterator<Item = &Session> {
        self.sessions.iter().rev().filter(move |s| s.project == project)
    }

    /// La sesión que se está viendo.
    pub fn open_one(&self) -> Option<(&Session, &Open)> {
        let open = self.open.as_ref()?;
        Some((self.session(open.id)?, open))
    }

    pub fn online(&self) -> bool {
        self.status == Status::Online
    }

    pub fn anything_running(&self) -> bool {
        self.workflows.iter().flat_map(|w| &w.nodes).any(|n| n.status == NodeStatus::Running)
    }

    pub fn agents_working(&self) -> usize {
        let talking = self.sessions.iter().filter(|s| s.status == SessionStatus::Working).count();
        self.system.map_or(0, |s| s.running_nodes as usize) + talking
    }

    /// Por qué no se puede conversar con un agente, si se sabe.
    pub fn problem(&self, backend: Backend) -> Option<&String> {
        let backends = self.backends.as_ref()?;
        backends.iter().find(|b| b.backend == backend)?.session_problem.as_ref()
    }

    pub fn groups(&self) -> Groups<'_> {
        let mut groups = Groups { needs: vec![], running: vec![], done: vec![] };
        for wf in &self.workflows {
            match wf.attention() {
                Some(attention) => groups.needs.push((wf, attention)),
                None if wf.status() == WorkflowStatus::Completed => groups.done.push(wf),
                None => groups.running.push(wf),
            }
        }
        // Lo que detuvo la persona corre menos prisa que una avería.
        let stopped = |w: &Workflow, a: &Attention| w.node(&a.node).is_ok_and(stopped);
        groups.needs.sort_by_key(|(w, a)| (a.kind, stopped(w, a), a.since));
        groups.done.sort_by_key(|w| Reverse(ended_at(w)));
        groups
    }

    pub fn answering(&self, key: &NodeKey) -> bool {
        self.answering.contains(key)
    }

    pub fn discarding(&self, id: WorkflowId) -> bool {
        self.discarding.contains(&id)
    }

    // --- Mensajes del daemon ---

    pub fn receive(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Status(status) => self.set_status(status),
            Incoming::Message(message) => self.message(message),
        }
    }

    fn set_status(&mut self, status: Status) {
        if self.status == status {
            return;
        }
        if self.online() {
            // Las respuestas pendientes ya no llegarán. El estado completo vendrá al reconectar.
            for (_, pending) in std::mem::take(&mut self.pending) {
                match pending {
                    Pending::OpenSession => {
                        self.starting = Create::Failed("se perdió la conexión".into());
                    }
                    Pending::CreateProject => {
                        self.creating = Create::Failed("se perdió la conexión".into());
                        self.changes |= Changes::PROJECTS;
                    }
                    Pending::Say { session, text, after } => {
                        self.unsent.push((session, text.clone()));
                        self.unsure.push(Unsure { session, text, after });
                        self.changes |= Changes::TALK;
                        self.fail(
                            "Se cortó la conexión al enviar. Conservo tu mensaje en la caja y, al \
                             volver, compruebo si llegó."
                                .into(),
                        );
                    }
                    Pending::CloneProject => self.clone_lost(),
                    _ => continue,
                }
                self.changes |= Changes::SESSIONS;
            }
            self.approving.clear();
            self.answering.clear();
            self.discarding.clear();
            self.log.disconnected();
            if let Some(diff) = &mut self.diff
                && let DiffState::Loading = diff.state
            {
                diff.state = DiffState::Failed("se perdió la conexión".into());
            }
        }
        self.status = status;
        self.changes |= Changes::STATUS | Changes::DIFF | Changes::LOG;
    }

    fn message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Hello { .. } => {}
            ServerMessage::Reply { id: SUBSCRIBE_ID, result } => match result {
                Ok(Reply::State { workflows, events, system, sessions, projects }) => {
                    self.projects = projects.into_iter().map(clean_project).collect();
                    self.changes |= Changes::PROJECTS;
                    if let View::Project(id) = self.view
                        && self.project(id).is_none()
                    {
                        self.show(View::Home);
                    }
                    self.sessions = sessions.into_iter().map(clean_session).collect();
                    self.changes |= Changes::SESSIONS;
                    self.reopen();
                    self.workflows = workflows.into_iter().map(sanitized).collect();
                    self.workflows.sort_by_key(|w| w.id);
                    self.events.clear();
                    events.into_iter().for_each(|e| self.push_event(e));
                    self.system = Some(system);
                    self.changes |= Changes::WORKFLOWS | Changes::EVENTS;
                    self.changes |= Changes::SYSTEM | Changes::MEMORY;
                    self.reconcile();
                }
                Ok(_) => self.fail("respuesta inesperada de stardustd".into()),
                Err(e) => self.fail(clean(&e, LINE_CHARS)),
            },
            ServerMessage::Reply { id, result } => {
                if let Some(pending) = self.pending.remove(&id) {
                    self.reply(pending, result.map_err(|e| clean(&e, LINE_CHARS)));
                }
            }
            ServerMessage::Workflow { workflow } => {
                self.put_workflow(sanitized(workflow));
                self.reconcile();
            }
            ServerMessage::Discarded { workflow } => {
                self.workflows.retain(|w| w.id != workflow);
                self.changes |= Changes::WORKFLOWS;
                self.reconcile();
            }
            ServerMessage::Project { project } => {
                let project = clean_project(project);
                match self.projects.binary_search_by_key(&project.id, |p| p.id) {
                    Ok(ix) => self.projects[ix] = project,
                    Err(ix) => self.projects.insert(ix, project),
                }
                self.changes |= Changes::PROJECTS;
            }
            ServerMessage::ProjectRemoved { project } => {
                self.projects.retain(|p| p.id != project);
                self.changes |= Changes::PROJECTS;
                if self.view == View::Project(project) {
                    self.show(View::Home);
                }
            }
            ServerMessage::Session { session } => {
                let session = clean_session(session);
                match self.sessions.binary_search_by_key(&session.id, |s| s.id) {
                    Ok(ix) => self.sessions[ix] = session,
                    Err(ix) => self.sessions.insert(ix, session),
                }
                self.changes |= Changes::SESSIONS;
                self.read_session_diff();
            }
            ServerMessage::SessionClosed { session } => {
                let project = self.session(session).and_then(|s| s.project);
                self.sessions.retain(|s| s.id != session);
                self.changes |= Changes::SESSIONS;
                if self.view == View::Session(session) {
                    self.show(project.map_or(View::NewSession, View::Project));
                }
            }
            ServerMessage::Conversation { session, updates } => {
                let Some(open) = self.open.as_mut().filter(|o| o.id == session) else { return };
                // Mientras se lee, la respuesta ya traerá esto.
                let Some(conversation) = &mut open.conversation else { return };
                for update in updates {
                    conversation.apply(clean_update(update));
                }
                self.changes |= Changes::TALK;
            }
            ServerMessage::Cloning { dest, stage, percent } => {
                self.clone_progress(&dest, stage, percent);
            }
            ServerMessage::Event { event } => {
                self.push_event(event);
                self.changes |= Changes::EVENTS;
            }
            ServerMessage::System { system } => {
                let old = self.system.replace(system).unwrap_or(system);
                if (System { available_mb: system.available_mb, ..old }) != system {
                    self.changes |= Changes::SYSTEM;
                }
                // La memoria libre baila sin parar: solo cuenta si cambia la cifra que se enseña.
                if old.available_mb * 10 / 1024 != system.available_mb * 10 / 1024 {
                    self.changes |= Changes::MEMORY;
                }
            }
        }
    }

    fn put_workflow(&mut self, new: Workflow) {
        match self.workflows.binary_search_by_key(&new.id, |w| w.id) {
            Ok(ix) => {
                let old = &mut self.workflows[ix];
                // Un log que crece llega muchas veces y no cambia nada fuera de su vista.
                for (old, new) in old.nodes.iter_mut().zip(&new.nodes) {
                    old.log_lines = new.log_lines;
                }
                if *old == new {
                    return;
                }
                *old = new;
            }
            Err(ix) => self.workflows.insert(ix, new),
        }
        self.changes |= Changes::WORKFLOWS;
    }

    fn push_event(&mut self, mut event: Event) {
        event.message = clean(&event.message, LINE_CHARS);
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// Ajusta lo que depende de los workflows después de que cambien.
    fn reconcile(&mut self) {
        if let Some(diff) = &mut self.diff {
            let node = self
                .workflows
                .iter()
                .find(|w| w.id == diff.node.0)
                .and_then(|w| w.node(&diff.node.1).ok());
            let current = node.and_then(|n| n.commit.as_ref());
            if current != Some(&diff.commit) && !matches!(diff.state, DiffState::Outdated) {
                diff.state = DiffState::Outdated;
                diff.accept_truncated = false;
                self.changes |= Changes::DIFF;
            }
        }
        let mut approving = std::mem::take(&mut self.approving);
        approving.retain(|(key, commit)| {
            self.node(key).is_some_and(|n| {
                n.status == NodeStatus::Checkpoint && n.commit.as_ref() == Some(commit)
            })
        });
        self.approving = approving;
        let mut answering = std::mem::take(&mut self.answering);
        answering.retain(|key| self.node(key).is_some_and(|n| !n.questions.is_empty()));
        self.answering = answering;

        let mut discarding = std::mem::take(&mut self.discarding);
        discarding.retain(|id| self.workflow(*id).is_some());
        self.discarding = discarding;
        // Lo entregado mientras tanto ya no se pierde: la pregunta sobra.
        let asked = self.confirming.and_then(|id| self.workflow(id));
        if asked.is_none_or(|w| w.delivered.is_some()) {
            self.confirming = None;
        }

        if self.active.is_some_and(|id| self.workflow(id).is_none()) {
            // Se ha descartado, o es de los terminados más antiguos, que ya no se envían.
            self.active = None;
            if matches!(self.view, View::Job(_) | View::Graph) {
                self.show(View::Work);
            }
        }
        // Con un diff delante, la selección no se mueve sola.
        let follow = self.follow && self.view != View::Job(Tab::Changes);
        let valid = |key: &NodeKey| Some(key.0) == self.active && self.node(key).is_some();
        if follow || !self.selected.as_ref().is_some_and(valid) {
            let current = self.active_workflow().map(|w| (w.id, current(w).spec.id.clone()));
            if self.selected != current {
                self.selected = current;
                self.changes |= Changes::VIEW;
            }
        }
        self.follow_log();
    }

    fn follow_log(&mut self) {
        let node = self.selection().map(|(w, n)| ((w.id, n.spec.id.clone()), n));
        let (source, total) = match node {
            Some((key, node)) => (Some((key, node.attempt)), node.log_lines),
            None => (None, 0),
        };
        if self.log.follow(source, total) {
            self.changes |= Changes::LOG;
        }
    }

    fn reply(&mut self, pending: Pending, result: Result<Reply, String>) {
        match pending {
            Pending::Approve { node } => match result {
                // El botón sigue bloqueado hasta que llegue el workflow ya aprobado.
                Ok(_) => self.inform("Aprobado".into()),
                Err(e) => {
                    self.approving.retain(|(key, _)| *key != node);
                    self.changes |= Changes::DIFF;
                    self.fail(format!("No se ha aprobado: {e}"));
                }
            },
            Pending::Diff { node, commit } => {
                let Some(diff) = &mut self.diff else { return };
                let expected = diff.node == node && diff.commit == commit;
                if !expected || !matches!(diff.state, DiffState::Loading) {
                    return;
                }
                diff.state = match result {
                    Ok(Reply::Diff { commit: compared, .. }) if compared != commit => {
                        DiffState::Outdated
                    }
                    Ok(Reply::Diff { text, truncated, .. }) => DiffState::Ready {
                        text: Rc::new(RefCell::new(DiffText::parse(&text))),
                        truncated,
                    },
                    Ok(_) => DiffState::Failed("respuesta inesperada de stardustd".into()),
                    Err(e) => DiffState::Failed(e),
                };
                self.changes |= Changes::DIFF;
            }
            Pending::Log { source, start } => {
                let lines = match result {
                    Ok(Reply::Log { start, total, lines }) => Ok((start, total, lines)),
                    Ok(_) => Err("respuesta inesperada de stardustd".into()),
                    Err(e) => Err(e),
                };
                if self.log.receive(&source, start, lines) {
                    self.changes |= Changes::LOG;
                }
            }
            Pending::Answer { node } => match result {
                Ok(_) => self.inform("Respuesta enviada: la fase vuelve a la cola".into()),
                Err(e) => {
                    self.answering.retain(|key| *key != node);
                    self.changes |= Changes::WORKFLOWS;
                    self.fail(format!("No se ha enviado la respuesta: {e}"));
                }
            },
            Pending::Discard { workflow } => match result {
                // El job desaparece al llegar `Discarded`.
                Ok(_) => self.inform("Job descartado".into()),
                Err(e) => {
                    self.discarding.retain(|id| *id != workflow);
                    self.changes |= Changes::WORKFLOWS;
                    self.fail(format!("No se ha descartado: {e}"));
                }
            },
            Pending::OpenSession => {
                self.starting = match result {
                    Ok(Reply::SessionOpened { session }) => {
                        self.open_session(session);
                        Create::Created
                    }
                    Ok(_) => Create::Failed("respuesta inesperada de stardustd".into()),
                    Err(e) => Create::Failed(e),
                };
                self.changes |= Changes::SESSIONS;
            }
            Pending::CreateProject => {
                self.creating = match result {
                    Ok(Reply::ProjectCreated { project }) => {
                        self.show(View::Project(project));
                        Create::Created
                    }
                    Ok(_) => Create::Failed("respuesta inesperada de stardustd".into()),
                    Err(e) => Create::Failed(e),
                };
                self.changes |= Changes::PROJECTS;
            }
            Pending::CloneProject => self.cloned(result),
            Pending::CancelClone => {}
            Pending::Branches { place } => {
                let Some(shown) = self.branches.as_mut().filter(|b| b.place == place) else {
                    return;
                };
                match result {
                    Ok(Reply::Branches { current, branches }) => {
                        // Sin limpiar: el nombre se devuelve tal cual, y git ya lo restringe.
                        (shown.current, shown.list, shown.note) = (current, branches, None);
                    }
                    Ok(_) => shown.note = Some("respuesta inesperada de stardustd".into()),
                    Err(e) => shown.note = Some(e),
                }
                self.changes |= Changes::SESSIONS;
            }
            Pending::Backends => match result {
                Ok(Reply::Backends { mut backends }) => {
                    for problem in backends.iter_mut().filter_map(|b| b.session_problem.as_mut()) {
                        *problem = clean(problem, LINE_CHARS);
                    }
                    self.backends = Some(backends);
                    self.changes |= Changes::SESSIONS;
                }
                Ok(_) => self.fail("respuesta inesperada de stardustd".into()),
                Err(e) => self.fail(format!("No se sabe qué agentes están listos: {e}")),
            },
            Pending::Models { backend } => {
                let offer = match result {
                    Ok(Reply::Models { mut models }) => {
                        for model in &mut models {
                            model.label = clean(&model.label, LINE_CHARS);
                        }
                        Offer::Ready(models)
                    }
                    Ok(_) => Offer::Failed("respuesta inesperada de stardustd".into()),
                    Err(e) => Offer::Failed(clean(&e, LINE_CHARS)),
                };
                self.models.insert(backend, offer);
                self.changes |= Changes::SESSIONS;
            }
            Pending::Conversation { session } => {
                let Some(open) = self.open.as_mut().filter(|o| o.id == session) else { return };
                match result {
                    Ok(Reply::Conversation { mut conversation }) => {
                        conversation.entries.iter_mut().for_each(clean_entry);
                        let total = conversation.forgotten + conversation.entries.len() as u64;
                        let said = |unsure: &Unsure| {
                            let new = total.saturating_sub(unsure.after) as usize;
                            let sent = reveal(&unsure.text);
                            conversation
                                .entries
                                .iter()
                                .rev()
                                .take(new)
                                .any(|e| matches!(e, Entry::Person { text } if *text == sent))
                        };
                        for unsure in self.unsure.extract_if(.., |u| u.session == session) {
                            if said(&unsure) {
                                self.unsent.retain(|u| *u != (session, unsure.text.clone()));
                                self.arrived.push((session, unsure.text));
                            }
                        }
                        open.conversation = Some(conversation);
                        self.changes |= Changes::TALK;
                    }
                    Ok(_) => self.fail("respuesta inesperada de stardustd".into()),
                    Err(e) => self.fail(e),
                }
            }
            Pending::Say { session, text, .. } => {
                if let Err(e) = result {
                    self.unsent.push((session, text));
                    self.changes |= Changes::TALK;
                    self.fail(format!("No se ha enviado: {e}"));
                }
            }
            Pending::SessionDiff { session, commit } => {
                let Some(open) = self.open.as_mut().filter(|o| o.id == session) else { return };
                if open.reading.as_ref() != Some(&commit) {
                    return;
                }
                open.reading = None;
                match result {
                    Ok(Reply::Diff { commit: compared, text, truncated }) => {
                        let text = Rc::new(RefCell::new(DiffText::parse(&text)));
                        open.diff = Some((compared, text, truncated));
                        self.changes |= Changes::TALK;
                        self.read_session_diff();
                    }
                    Ok(_) => self.fail("respuesta inesperada de stardustd".into()),
                    Err(e) => self.fail(format!("No se pueden leer los cambios: {e}")),
                }
            }
            Pending::Quiet => {
                if let Err(e) = result {
                    self.fail(e);
                }
            }
            Pending::Action(done) => match result {
                Ok(_) => self.inform(done),
                Err(e) => self.fail(e),
            },
        }
    }

    // --- Lo que hace la persona ---

    fn request(&mut self, command: Command, pending: Pending) -> Result<(), String> {
        let id = self.next_id;
        self.link.send(id, command)?;
        self.next_id += 1;
        self.pending.insert(id, pending);
        Ok(())
    }

    fn action(&mut self, command: Command, done: impl Into<String>) {
        if let Err(e) = self.request(command, Pending::Action(done.into())) {
            self.fail(e);
        }
    }

    pub fn inform(&mut self, text: String) {
        self.notice = Some(Notice { error: false, text });
        self.changes |= Changes::NOTICE;
    }

    pub fn fail(&mut self, text: String) {
        self.notice = Some(Notice { error: true, text });
        self.changes |= Changes::NOTICE;
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
        self.changes |= Changes::NOTICE;
    }

    pub fn show(&mut self, view: View) {
        if view == View::Job(Tab::Changes) {
            return self.open_diff();
        }
        if matches!(view, View::Job(_) | View::Graph) && self.active_workflow().is_none() {
            return;
        }
        // Un diff puede ocupar megas: no se guarda fuera de su vista.
        self.diff = None;
        self.confirming = None;
        self.open = None;
        self.view = view;
        self.changes |= Changes::VIEW | Changes::DIFF;
    }

    pub fn open_session(&mut self, id: SessionId) {
        self.show(View::Session(id));
        self.open = Some(Open { id, conversation: None, diff: None, reading: None });
        self.changes |= Changes::TALK;
        let read = Command::ReadConversation { session: id };
        if self.online()
            && let Err(e) = self.request(read, Pending::Conversation { session: id })
        {
            self.fail(e);
        }
        self.read_session_diff();
    }

    /// Tras reconectar, lo que se veía puede haber cambiado.
    fn reopen(&mut self) {
        if let View::Session(id) = self.view {
            match self.session(id) {
                Some(_) => self.open_session(id),
                None => self.show(View::NewSession),
            }
        }
    }

    /// Pide los cambios de la sesión abierta si los que se enseñan ya no son los suyos.
    fn read_session_diff(&mut self) {
        let Some((session, open)) = self.open_one() else { return };
        let (id, commit) = (session.id, session.commit.clone());
        let shown = open.diff.as_ref().map(|(commit, ..)| commit);
        if shown == commit.as_ref() || open.reading.is_some() {
            return;
        }
        let Some(commit) = commit else {
            self.open.as_mut().expect("está abierta").diff = None;
            self.changes |= Changes::TALK;
            return;
        };
        let pending = Pending::SessionDiff { session: id, commit: commit.clone() };
        if self.request(Command::ReadSessionDiff { session: id }, pending).is_ok() {
            self.open.as_mut().expect("está abierta").reading = Some(commit);
        }
    }

    /// Pregunta qué agentes están listos: puede cambiar entre una sesión y la siguiente.
    pub fn read_backends(&mut self) {
        if self.online()
            && let Err(e) = self.request(Command::Backends, Pending::Backends)
        {
            self.fail(e);
        }
    }

    /// Pide los modelos de un agente. Mientras llegan, sigue valiendo la lista que hubiera.
    pub fn read_models(&mut self, backend: Backend) {
        let asked = |p: &Pending| matches!(p, Pending::Models { backend: b } if *b == backend);
        if !self.online() || self.pending.values().any(asked) {
            return;
        }
        let offer = match self.request(Command::Models { backend }, Pending::Models { backend }) {
            Ok(_) if matches!(self.models.get(&backend), Some(Offer::Ready(_))) => return,
            Ok(_) => Offer::Reading,
            Err(e) => Offer::Failed(e),
        };
        self.models.insert(backend, offer);
        self.changes |= Changes::SESSIONS;
    }

    /// Pide las ramas de un sitio. Mientras llegan, siguen valiendo las que hubiera de él.
    pub fn read_branches(&mut self, place: Place) {
        if !self.online() {
            return;
        }
        if self.branches.as_ref().is_none_or(|b| b.place != place) {
            let note = Some("Buscando las ramas…".into());
            self.branches =
                Some(Branches { place: place.clone(), current: None, list: vec![], note });
        }
        let command = Command::Branches { place: place.clone() };
        if let Err(e) = self.request(command, Pending::Branches { place }) {
            self.fail(e);
        }
        self.changes |= Changes::SESSIONS;
    }

    pub fn create_project(&mut self, name: String, repo: PathBuf) {
        if self.creating == Create::Sending {
            return;
        }
        let command = Command::CreateProject { name, repo };
        self.creating = match self.request(command, Pending::CreateProject) {
            Ok(()) => Create::Sending,
            Err(e) => Create::Failed(e),
        };
        self.changes |= Changes::PROJECTS;
    }

    pub fn rename_project(&mut self, project: ProjectId, name: String) {
        if let Err(e) = self.request(Command::RenameProject { project, name }, Pending::Quiet) {
            self.fail(e);
        }
    }

    pub fn remove_project(&mut self, project: ProjectId) {
        let done = match self.sessions_of(Some(project)).next() {
            Some(_) => "Proyecto quitado. Sus sesiones siguen, sin proyecto",
            None => "Proyecto quitado. Su carpeta no se ha tocado",
        };
        self.action(Command::RemoveProject { project }, done);
    }

    pub fn start_session(
        &mut self,
        place: Place,
        base: Option<String>,
        engine: Engine,
        text: String,
    ) {
        if self.starting == Create::Sending {
            return;
        }
        let command = Command::OpenSession { place, base, engine, text };
        self.starting = match self.request(command, Pending::OpenSession) {
            Ok(()) => Create::Sending,
            Err(e) => Create::Failed(e),
        };
        self.changes |= Changes::SESSIONS;
    }

    /// Si no se puede enviar, el texto se queda donde estaba.
    pub fn say(&mut self, session: SessionId, text: String) -> bool {
        let command = Command::Say { session, text: text.clone() };
        let known = self.open.as_ref().filter(|o| o.id == session);
        let after = known.and_then(|o| o.conversation.as_ref());
        let after = after.map_or(0, |c| c.forgotten + c.entries.len() as u64);
        let sent = self.request(command, Pending::Say { session, text, after });
        if let Err(e) = &sent {
            self.fail(format!("No se ha enviado: {e}"));
        }
        sent.is_ok()
    }

    pub fn interrupt(&mut self, session: SessionId) {
        if let Err(e) = self.request(Command::Interrupt { session }, Pending::Quiet) {
            self.fail(e);
        }
    }

    /// Entrega los cambios que se están viendo, y solo esos.
    pub fn deliver_session(&mut self, delivery: Delivery) {
        let Some((session, open)) = self.open_one() else { return };
        let Some((commit, _, false)) = &open.diff else { return };
        if session.commit.as_ref() != Some(commit) || session.status != SessionStatus::Waiting {
            return;
        }
        let command = Command::Deliver { session: session.id, commit: commit.clone(), delivery };
        let done = match delivery {
            Delivery::Merge => "Cambios fusionados",
            Delivery::PullRequest => "Pull request abierto",
        };
        self.action(command, done);
    }

    pub fn close_session(&mut self, session: SessionId) {
        self.action(Command::CloseSession { session }, "Sesión cerrada");
    }

    pub fn open_workflow(&mut self, id: WorkflowId) {
        let Some(node) = self.workflow(id).map(|w| current(w).spec.id.clone()) else { return };
        // Antes que la selección, para no pedir el diff de una vista que se cierra.
        self.active = Some(id);
        self.show(View::Job(Tab::Summary));
        self.select((id, node));
        self.follow = true;
    }

    /// Abre un job por una fase concreta.
    pub fn open_node(&mut self, key: NodeKey, tab: Tab) {
        if self.node(&key).is_none() {
            return; // Descartado mientras se elegía.
        }
        self.open_workflow(key.0);
        self.select(key);
        self.show(View::Job(tab));
    }

    /// Un paso atrás: del grafo al job y del job a Trabajo. La bienvenida no vuelve a salir.
    pub fn back(&mut self) {
        match self.view {
            View::Welcome
            | View::Home
            | View::Work
            | View::Session(_)
            | View::NewSession
            | View::Project(_)
            | View::Settings => {}
            View::NewProject => self.show(View::Home),
            View::Graph => self.show(View::Job(Tab::Summary)),
            View::Job(_) => self.show(View::Work),
        }
    }

    /// La persona está con esta fase: que no cambie sola.
    pub fn hold(&mut self) {
        self.follow = false;
    }

    pub fn select(&mut self, key: NodeKey) {
        self.follow = false;
        if self.selected.as_ref() == Some(&key) {
            return;
        }
        self.active = Some(key.0);
        self.selected = Some(key);
        self.changes |= Changes::VIEW;
        self.follow_log();
        if self.view == View::Job(Tab::Changes) {
            self.open_diff();
        }
    }

    /// Muestra el diff del nodo seleccionado y lo pide si hace falta.
    pub fn open_diff(&mut self) {
        self.open = None;
        self.view = View::Job(Tab::Changes);
        self.changes |= Changes::VIEW | Changes::DIFF;
        let Some((key, commit)) = self
            .selection()
            .and_then(|(w, n)| Some(((w.id, n.spec.id.clone()), n.commit.clone()?)))
        else {
            self.diff = None;
            return;
        };
        let current = self.diff.as_ref().is_some_and(|d| {
            d.node == key
                && d.commit == commit
                && matches!(d.state, DiffState::Loading | DiffState::Ready { .. })
        });
        if current {
            return;
        }
        let command = Command::ReadDiff { workflow: key.0, node: key.1.clone() };
        let pending = Pending::Diff { node: key.clone(), commit: commit.clone() };
        let state = match self.request(command, pending) {
            Ok(()) => DiffState::Loading,
            Err(e) => DiffState::Failed(e),
        };
        self.diff = Some(Diff { node: key, commit, state, accept_truncated: false });
    }

    pub fn accept_truncated(&mut self, accept: bool) {
        if let Some(diff) = &mut self.diff {
            diff.accept_truncated = accept;
            self.changes |= Changes::DIFF;
        }
    }

    pub fn approval(&self) -> Approval {
        let Some((workflow, node)) = self.selection() else { return Approval::None };
        if node.spec.kind != NodeKind::Gate || node.status != NodeStatus::Checkpoint {
            return Approval::None;
        }
        let key = (workflow.id, node.spec.id.clone());
        if self.approving.iter().any(|(sent, _)| *sent == key) {
            return Approval::Sent;
        }
        match &self.diff {
            _ if !self.online() => Approval::Offline,
            Some(Diff {
                node: shown,
                commit,
                state: DiffState::Ready { truncated, .. },
                accept_truncated,
            }) if *shown == key && node.commit.as_ref() == Some(commit) => {
                if *truncated && !accept_truncated {
                    Approval::NeedsAccept
                } else {
                    Approval::Ready { node: key, commit: commit.clone() }
                }
            }
            _ => Approval::NeedsDiff,
        }
    }

    /// Aprueba el commit cuyo diff está en pantalla. Mientras se resuelve no se envía otra.
    pub fn approve(&mut self) {
        let Approval::Ready { node, commit } = self.approval() else { return };
        let command =
            Command::Approve { workflow: node.0, node: node.1.clone(), commit: commit.clone() };
        match self.request(command, Pending::Approve { node: node.clone() }) {
            Ok(()) => self.approving.push((node, commit)),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::DIFF;
    }

    pub fn reject(&mut self, (workflow, node): NodeKey, reason: String) {
        let done = "Trabajo rechazado";
        self.action(Command::Reject { workflow, node, reason }, done);
    }

    pub fn retry(&mut self, (workflow, node): NodeKey) {
        let done = "La fase vuelve a la cola";
        self.action(Command::Retry { workflow, node }, done);
    }

    pub fn cancel(&mut self, workflow: WorkflowId) {
        self.action(Command::Cancel { workflow }, "Job detenido");
    }

    /// Repite todas las fases que la persona detuvo: en un grafo pueden ser varias.
    pub fn resume(&mut self, workflow: WorkflowId) {
        let Some(wf) = self.workflow(workflow) else { return };
        let nodes = wf.nodes.iter().filter(|n| stopped(n)).map(|n| n.spec.id.clone());
        for node in nodes.collect::<Vec<_>>() {
            self.retry((workflow, node));
        }
    }

    pub fn confirm_discard(&mut self, workflow: WorkflowId) {
        self.confirming = Some(workflow);
        // En una ventana baja, el aviso anterior taparía la pregunta.
        if self.notice.as_ref().is_some_and(|n| !n.error) {
            self.dismiss_notice();
        }
        self.changes |= Changes::WORKFLOWS;
    }

    /// No se descarta.
    pub fn keep(&mut self) {
        self.confirming = None;
        self.changes |= Changes::WORKFLOWS;
    }

    /// Mientras se resuelve no se envía otra vez.
    pub fn discard(&mut self, workflow: WorkflowId) {
        if self.discarding(workflow) {
            return;
        }
        match self.request(Command::Discard { workflow }, Pending::Discard { workflow }) {
            Ok(()) => self.discarding.push(workflow),
            Err(e) => self.fail(e),
        }
        self.keep();
    }

    pub fn directive(&mut self, (workflow, node): NodeKey, text: String) {
        let done = "Instrucción guardada para el siguiente intento";
        self.action(Command::Directive { workflow, node, text }, done);
    }

    /// Contesta a las preguntas de un agente. Mientras se resuelve no se envía otra vez.
    pub fn answer(&mut self, key: NodeKey, text: String) {
        if self.answering(&key) {
            return;
        }
        let (workflow, node) = key.clone();
        let command = Command::Answer { workflow, node, text };
        match self.request(command, Pending::Answer { node: key.clone() }) {
            Ok(()) => self.answering.push(key),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::WORKFLOWS;
    }

    /// Apaga el servicio; al faltar, la conexión arranca el que acompaña a esta app.
    pub fn restart_service(&mut self) {
        match self.status {
            Status::Online => {
                if let Err(e) = self.request(Command::Shutdown, Pending::Quiet) {
                    self.fail(e);
                }
            }
            _ => self.link.restart(),
        }
    }

    pub fn toggle_running(&mut self) {
        let Some(system) = self.system else { return };
        let running = !system.running;
        let done = if running {
            "En marcha"
        } else {
            "En pausa: lo que está en marcha termina, pero no empieza nada nuevo"
        };
        self.action(Command::SetRunning { running }, done);
    }

    /// Pide las líneas visibles que falten. La vista del log lo llama al pintar.
    pub fn read_log(&mut self, visible: Range<u64>) {
        if !self.online() {
            return;
        }
        let Some(source) = self.log.source().cloned() else { return };
        for (start, count) in self.log.want(visible) {
            let ((workflow, node), _) = source.clone();
            let command = Command::ReadLog { workflow, node, start, count };
            let pending = Pending::Log { source: source.clone(), start };
            if let Err(e) = self.request(command, pending) {
                self.log.receive(&source, start, Err(e));
            }
        }
    }

    pub fn tick(&mut self) {
        self.changes |= Changes::CLOCK;
    }
}

/// La fase que cuenta cómo va un job: la que espera a alguien, la que está en marcha, la
/// siguiente o, si ha terminado, la última.
pub fn current(workflow: &Workflow) -> &Node {
    let nodes = &workflow.nodes;
    let first = |s| nodes.iter().find(|n| n.status == s);
    workflow
        .attention()
        .and_then(|a| nodes.iter().find(|n| n.spec.id == a.node))
        .or_else(|| first(NodeStatus::Running))
        .or_else(|| first(NodeStatus::Queued))
        .unwrap_or(&nodes[nodes.len() - 1])
}

/// La persona rechazó el trabajo: el gate llegó a tener algo que revisar.
pub fn rejected(node: &Node) -> bool {
    node.spec.kind == NodeKind::Gate && node.status == NodeStatus::Failed && node.commit.is_some()
}

/// La persona detuvo la fase: no es una avería. El protocolo solo lo distingue por el texto, así
/// que se compara entero para no ocultar un fallo que lo contenga.
pub fn stopped(node: &Node) -> bool {
    node.status == NodeStatus::Failed
        && node.questions.is_empty()
        && !rejected(node)
        && matches!(node.error.as_deref(), Some("detenido por ti" | "cancelado"))
}

pub fn ended_at(workflow: &Workflow) -> u64 {
    workflow.nodes.iter().filter_map(|n| n.ended_at).max().unwrap_or(workflow.created_at)
}

/// Solo se abren enlaces de GitHub, y sin nada raro que pueda engañar al navegador.
pub fn github_url(url: &str) -> bool {
    url.strip_prefix("https://github.com/")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_graphic()))
}

fn clean_project(mut project: Project) -> Project {
    project.name = clean(&project.name, NAME_CHARS);
    project
}

fn clean_session(mut session: Session) -> Session {
    session.title = clean(&session.title, NAME_CHARS);
    session.base_branch = clean(&session.base_branch, NAME_CHARS);
    for text in [&mut session.model, &mut session.delivered].into_iter().flatten() {
        *text = clean(text, LINE_CHARS);
    }
    session
}

fn clean_update(update: Update) -> Update {
    match update {
        Update::Add { mut entry } => {
            clean_entry(&mut entry);
            Update::Add { entry }
        }
        Update::Text { text } => Update::Text { text: reveal(&text) },
        other => other,
    }
}

fn clean_entry(entry: &mut Entry) {
    match entry {
        Entry::Person { text } | Entry::Agent { text } | Entry::Note { text } => {
            *text = reveal(text);
        }
        Entry::Problem { text } => *text = clean_block(text, BLOCK_CHARS),
        Entry::Step { tool, detail, .. } => {
            *tool = clean(tool, NAME_CHARS);
            *detail = clean(detail, LINE_CHARS);
        }
    }
}

fn sanitized(mut workflow: Workflow) -> Workflow {
    let line = |s: &mut String, max| *s = clean(s, max);
    let block = |s: &mut String| *s = clean_block(s, BLOCK_CHARS);
    line(&mut workflow.spec.name, NAME_CHARS);
    line(&mut workflow.spec.base_branch, NAME_CHARS);
    workflow.spec.repo = clean(&workflow.spec.repo.to_string_lossy(), LINE_CHARS).into();
    workflow.delivered.iter_mut().for_each(|d| line(d, LINE_CHARS));
    for edge in &mut workflow.spec.edges {
        line(&mut edge.label, 40);
    }
    for node in &mut workflow.nodes {
        line(&mut node.spec.name, NAME_CHARS);
        match &mut node.spec.kind {
            NodeKind::Agent { prompt, engine: Engine { model, .. }, .. } => {
                block(prompt);
                model.iter_mut().for_each(|m| line(m, NAME_CHARS));
            }
            NodeKind::Command { run, fix } => {
                block(run);
                if let Some(FixLoop { engine: Engine { model: Some(model), .. }, .. }) = fix {
                    line(model, NAME_CHARS);
                }
            }
            NodeKind::Gate => {}
        }
        for step in &mut node.steps {
            line(&mut step.tool, NAME_CHARS);
            line(&mut step.detail, LINE_CHARS);
        }
        block(&mut node.summary);
        node.error.iter_mut().for_each(block);
        node.questions.iter_mut().for_each(block);
        node.directives.iter_mut().for_each(block);
        // Se devuelve tal cual al aprobar, así que no se retoca: si no es un hash, no se usa.
        node.commit.take_if(|c| c.len() > 64 || !c.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    workflow
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use stardust_core::{
        AttentionKind, Delivery, DiffStat, Engines, EventKind, Job, protocol::Request,
    };

    use super::*;

    const SYSTEM: System =
        System { running: true, running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 };

    fn gate() -> NodeKey {
        (WorkflowId(1), "aprobacion".try_into().unwrap())
    }

    fn job(repo: &str) -> Job {
        Job {
            name: "Demo".into(),
            repo: repo.into(),
            base_branch: "main".into(),
            task: "x".into(),
            setup: String::new(),
            check: "true".into(),
            engines: Engines::default(),
            delivery: Delivery::Merge,
        }
    }

    /// Workflow con todo verificado y el gate esperando con `commit`.
    pub(super) fn at_gate(commit: &str) -> Workflow {
        let mut wf = Workflow::new(WorkflowId(1), job("/r").spec(), 0).unwrap();
        for id in wf.nodes.iter().map(|n| n.spec.id.clone()).collect::<Vec<_>>() {
            let attempt = wf.start(&id, 1).unwrap();
            wf.finish(&id, attempt, commit.into(), DiffStat::default(), String::new(), 2).unwrap();
        }
        wf
    }

    pub(super) fn model(workflow: Workflow) -> (Model, Receiver<Vec<u8>>) {
        let (link, rx) = Link::for_test();
        let mut model = Model::new(link);
        model.receive(Incoming::Status(Status::Online));
        reply(
            &mut model,
            SUBSCRIBE_ID,
            Ok(Reply::State {
                workflows: vec![workflow],
                events: vec![],
                system: SYSTEM,
                sessions: vec![],
                projects: vec![],
            }),
        );
        model.open_workflow(WorkflowId(1));
        (model, rx)
    }

    pub(super) fn reply(model: &mut Model, id: u64, result: Result<Reply, String>) {
        model.receive(Incoming::Message(ServerMessage::Reply { id, result }));
    }

    fn update(model: &mut Model, workflow: Workflow) {
        model.receive(Incoming::Message(ServerMessage::Workflow { workflow }));
    }

    pub(super) fn sent(rx: &Receiver<Vec<u8>>) -> Vec<Request> {
        rx.try_iter().map(|l| serde_json::from_slice(&l).unwrap()).collect()
    }

    /// Abre el diff del gate y contesta a la petición.
    fn review(model: &mut Model, rx: &Receiver<Vec<u8>>, truncated: bool) {
        model.open_diff();
        let [request] = &sent(rx)[..] else { panic!("se esperaba una petición") };
        assert!(matches!(request.command, Command::ReadDiff { .. }));
        let commit = model.diff.as_ref().unwrap().commit.clone();
        reply(model, request.id, Ok(Reply::Diff { commit, text: "+x".into(), truncated }));
    }

    #[test]
    fn approval_needs_the_diff_and_sends_the_commit_shown() {
        let (mut model, rx) = model(at_gate("aaa1"));
        assert_eq!(model.selected, Some(gate()), "se abre por lo que espera a la persona");
        assert_eq!(model.approval(), Approval::NeedsDiff);
        model.approve();
        assert!(sent(&rx).is_empty());

        review(&mut model, &rx, false);
        assert_eq!(model.approval(), Approval::Ready { node: gate(), commit: "aaa1".into() });
        model.approve();
        model.approve(); // Doble clic.
        let [request] = &sent(&rx)[..] else { panic!("debe salir una sola aprobación") };
        assert!(matches!(&request.command, Command::Approve { commit, .. } if commit == "aaa1"));
        assert_eq!(model.approval(), Approval::Sent);

        reply(&mut model, request.id, Ok(Reply::Done));
        assert_eq!(model.approval(), Approval::Sent, "bloqueado hasta ver el nuevo estado");
        let mut merged = at_gate("aaa1");
        merged.approve(&gate().1, 3).unwrap();
        update(&mut model, merged);
        assert_eq!(model.approval(), Approval::None);
    }

    #[test]
    fn a_new_commit_invalidates_the_review() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, false);
        update(&mut model, at_gate("bbb2"));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Outdated));
        assert_eq!(model.approval(), Approval::NeedsDiff);
        model.approve();
        assert!(sent(&rx).is_empty());

        // Volver al commit anterior tampoco revive lo visto.
        update(&mut model, at_gate("aaa1"));
        assert_eq!(model.approval(), Approval::NeedsDiff);
        review(&mut model, &rx, false);
        assert!(matches!(model.approval(), Approval::Ready { .. }));
    }

    #[test]
    fn a_late_diff_does_not_count_for_the_new_commit() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.open_diff();
        let old = sent(&rx)[0].id;
        update(&mut model, at_gate("bbb2"));
        model.open_diff();
        let diff =
            |text: &str| Reply::Diff { commit: "aaa1".into(), text: text.into(), truncated: false };
        reply(&mut model, old, Ok(diff("+viejo")));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Loading));
        assert_eq!(model.approval(), Approval::NeedsDiff);
    }

    #[test]
    fn a_diff_of_another_commit_cannot_be_approved() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.open_diff();
        let id = sent(&rx)[0].id;
        let diff = Reply::Diff { commit: "bbb2".into(), text: "+x".into(), truncated: false };
        reply(&mut model, id, Ok(diff));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Outdated));
        assert_eq!(model.approval(), Approval::NeedsDiff);
    }

    #[test]
    fn a_truncated_diff_needs_explicit_acceptance() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, true);
        assert_eq!(model.approval(), Approval::NeedsAccept);
        model.approve();
        assert!(sent(&rx).is_empty());
        model.accept_truncated(true);
        assert!(matches!(model.approval(), Approval::Ready { .. }));
        update(&mut model, at_gate("bbb2"));
        assert!(!model.diff.as_ref().unwrap().accept_truncated);
    }

    #[test]
    fn a_failed_approval_can_be_repeated() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, false);
        model.approve();
        reply(&mut model, sent(&rx)[0].id, Err("checkout con cambios".into()));
        assert!(model.notice.as_ref().unwrap().error);
        assert!(matches!(model.approval(), Approval::Ready { .. }));

        model.approve();
        model.receive(Incoming::Status(Status::Offline("x".into())));
        assert_eq!(model.approval(), Approval::Offline);
    }

    #[test]
    fn log_growth_only_repaints_the_log() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.take_changes();
        update(&mut model, at_gate("aaa1"));
        assert!(model.take_changes().is_empty(), "sin cambios no se repinta");
        let mut wf = at_gate("aaa1");
        wf.nodes.last_mut().unwrap().log_lines = 5;
        update(&mut model, wf);
        assert_eq!(model.take_changes(), Changes::LOG);
        model.read_log(0..5);
        assert!(matches!(sent(&rx)[0].command, Command::ReadLog { start: 0, count: 5, .. }));
    }

    #[test]
    fn free_memory_does_not_repaint_everything() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let system = |system, model: &mut Model| {
            model.take_changes();
            model.receive(Incoming::Message(ServerMessage::System { system }));
            model.take_changes()
        };
        assert!(system(System { available_mb: 3, ..SYSTEM }, &mut model).is_empty());
        let more = System { available_mb: 2000, ..SYSTEM };
        assert_eq!(system(more, &mut model), Changes::MEMORY);
        assert_eq!(system(System { running_nodes: 1, ..more }, &mut model), Changes::SYSTEM);
    }

    #[test]
    fn hostile_text_is_neutralized_on_arrival() {
        let mut wf = at_gate("no-es-hash");
        wf.spec.name = "\u{1b}[31mDemo\u{202e}".into();
        wf.nodes[0].summary = format!("a\u{7}\n{}", "x".repeat(99_999));
        let (mut model, _rx) = model(wf);
        let wf = &model.workflows[0];
        assert_eq!(wf.spec.name, "Demo‹U+202E›");
        assert!(wf.nodes[0].summary.starts_with("a‹U+0007›\nx"));
        assert!(wf.nodes[0].summary.chars().count() < BLOCK_CHARS + 50);
        assert_eq!(wf.nodes.last().unwrap().commit, None);
        model.open_diff();
        assert!(model.diff.is_none(), "sin commit fiable no hay diff que aprobar");
    }

    #[test]
    fn events_are_bounded() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        for seq in 0..MAX_EVENTS as u64 + 10 {
            let event = Event {
                seq,
                at: 0,
                workflow: None,
                node: None,
                kind: EventKind::System,
                message: "x".into(),
            };
            model.receive(Incoming::Message(ServerMessage::Event { event }));
        }
        assert_eq!((model.events.len(), model.events[0].seq), (MAX_EVENTS, 10));
    }

    fn failed(error: &str) -> Workflow {
        let mut wf = Workflow::new(WorkflowId(1), job("/r").spec(), 0).unwrap();
        let id = wf.nodes[0].spec.id.clone();
        let attempt = wf.start(&id, 1).unwrap();
        wf.fail(&id, attempt, error.into(), 2).unwrap();
        wf
    }

    #[test]
    fn a_discard_is_confirmed_sent_once_and_leaves_the_job() {
        let id = WorkflowId(1);
        let (mut model, rx) = model(failed("código 1"));
        model.confirm_discard(id);
        assert!(sent(&rx).is_empty(), "preguntar no descarta");
        model.keep();
        assert_eq!(model.confirming, None);

        model.confirm_discard(id);
        model.discard(id);
        model.discard(id); // Doble clic.
        let [request] = &sent(&rx)[..] else { panic!("debe salir un solo descarte") };
        assert!(matches!(request.command, Command::Discard { workflow } if workflow == id));
        assert_eq!(model.confirming, None);

        // Si falla, sigue ahí y se puede repetir.
        reply(&mut model, request.id, Err("ocupado".into()));
        assert!(model.workflow(id).is_some() && !model.discarding(id));
        model.discard(id);
        assert_eq!(sent(&rx).len(), 1);

        model.receive(Incoming::Message(ServerMessage::Discarded { workflow: id }));
        assert!(model.workflows.is_empty() && !model.discarding(id));
        assert_eq!((model.view, model.active, &model.selected), (View::Work, None, &None));
    }

    #[test]
    fn discarding_another_job_does_not_move_the_view() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let other = Workflow::new(WorkflowId(2), job("/r").spec(), 0).unwrap();
        update(&mut model, other);
        model.receive(Incoming::Message(ServerMessage::Discarded { workflow: WorkflowId(2) }));
        assert_eq!((model.view, &model.selected), (View::Job(Tab::Summary), &Some(gate())));
    }

    #[test]
    fn a_stopped_job_is_not_a_failure() {
        let is_stopped = |error| stopped(&failed(error).nodes[0]);
        assert!(is_stopped("detenido por ti") && is_stopped("cancelado"));
        assert!(!is_stopped("código 1: cancelado"), "un fallo no se disfraza de parada");
        let mut refused = at_gate("aaa1");
        refused.reject(&gate().1, "cancelado".into(), 3).unwrap();
        let node = refused.node(&gate().1).unwrap();
        assert!(rejected(node) && !stopped(node), "un rechazo es un rechazo, diga lo que diga");

        let (mut model, rx) = model(failed("detenido por ti"));
        model.resume(WorkflowId(1));
        let [request] = &sent(&rx)[..] else { panic!("se repite solo la fase detenida") };
        assert!(matches!(request.command, Command::Retry { .. }));
    }

    /// Recién creado, con la primera fase preguntando.
    fn asking() -> Workflow {
        let mut wf = Workflow::new(WorkflowId(1), job("/r").spec(), 0).unwrap();
        let id = wf.nodes[0].spec.id.clone();
        let attempt = wf.start(&id, 1).unwrap();
        wf.ask(&id, attempt, vec!["¿A o\u{202e} B?".into()], 2).unwrap();
        wf
    }

    #[test]
    fn answers_are_sent_once_and_can_be_repeated_if_rejected() {
        let (mut model, rx) = model(asking());
        let key = model.selected.clone().unwrap();
        assert_eq!(model.node(&key).unwrap().questions, ["¿A o‹U+202E› B?"]);
        model.answer(key.clone(), "A".into());
        model.answer(key.clone(), "A".into());
        let [request] = &sent(&rx)[..] else { panic!("debe salir una sola respuesta") };
        assert!(matches!(&request.command, Command::Answer { text, .. } if text == "A"));
        assert!(model.answering(&key));
        reply(&mut model, request.id, Err("entrega en curso".into()));
        assert!(!model.answering(&key) && model.notice.as_ref().unwrap().error);

        model.answer(key.clone(), "A".into());
        let mut wf = asking();
        wf.retry(&key.1).unwrap();
        update(&mut model, wf);
        assert!(!model.answering(&key), "ya no hay nada que contestar");
    }

    #[test]
    fn groups_put_first_what_needs_a_person() {
        let with_id = |mut wf: Workflow, id| {
            wf.id = WorkflowId(id);
            wf
        };
        let mut done = at_gate("aaa1");
        done.approve(&gate().1, 3).unwrap();
        let fresh = Workflow::new(WorkflowId(4), job("/r").spec(), 0).unwrap();
        let (mut model, _rx) = model(at_gate("aaa1"));
        for wf in [with_id(done, 2), with_id(asking(), 3), fresh] {
            update(&mut model, wf);
        }
        let groups = model.groups();
        let needs: Vec<_> = groups.needs.iter().map(|(w, a)| (w.id.0, a.kind)).collect();
        assert_eq!(needs, [(3, AttentionKind::Decide), (1, AttentionKind::Review)]);
        assert_eq!((groups.running[0].id.0, groups.done[0].id.0), (4, 2));
    }

    #[test]
    fn selection_follows_the_current_phase_until_someone_chooses() {
        let mut wf = Workflow::new(WorkflowId(1), job("/r").spec(), 0).unwrap();
        let ids: Vec<_> = wf.nodes.iter().map(|n| n.spec.id.clone()).collect();
        let (mut model, _rx) = model(wf.clone());
        let mut advance = |model: &mut Model, id: &NodeId| {
            let attempt = wf.start(id, 1).unwrap();
            let diff = DiffStat::default();
            wf.finish(id, attempt, "aaa1".into(), diff, String::new(), 2).unwrap();
            update(model, wf.clone());
            model.selected.clone().unwrap().1
        };
        assert_eq!(advance(&mut model, &ids[0]), ids[1]);
        model.select((WorkflowId(1), ids[0].clone()));
        assert_eq!(advance(&mut model, &ids[1]), ids[0]);
    }

    #[test]
    fn back_goes_up_one_level_at_a_time() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.show(View::Graph);
        let mut views = vec![];
        for _ in 0..4 {
            model.back();
            views.push(model.view);
        }
        assert_eq!(views, [View::Job(Tab::Summary), View::Work, View::Work, View::Work]);
    }

    #[test]
    fn a_job_the_daemon_forgets_returns_home() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let state = Reply::State {
            workflows: vec![],
            events: vec![],
            system: SYSTEM,
            sessions: vec![],
            projects: vec![],
        };
        reply(&mut model, SUBSCRIBE_ID, Ok(state));
        assert_eq!((model.view, &model.selected), (View::Work, &None));
    }

    fn session(commit: Option<&str>) -> Session {
        Session {
            id: SessionId(3),
            title: "Resta".into(),
            project: None,
            repo: "/r".into(),
            base_branch: "main".into(),
            branch: "stardust/sesion-3".into(),
            worktree: "/w".into(),
            engine: Engine::default(),
            status: SessionStatus::Waiting,
            model: None,
            cost_usd: 0.,
            diff: Default::default(),
            commit: commit.map(Into::into),
            delivered: None,
            created_at: 0,
        }
    }

    #[test]
    fn a_session_shows_its_talk_and_delivers_only_what_was_seen() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, m| model.receive(Incoming::Message(m));
        let sent = || {
            let requests = rx.try_iter().map(|l| serde_json::from_slice(&l).unwrap());
            requests.collect::<Vec<Request>>()
        };
        send(&mut model, ServerMessage::Session { session: session(None) });
        model.open_session(SessionId(3));
        let asked = sent();
        assert!(matches!(asked.last().unwrap().command, Command::ReadConversation { .. }));
        let update = |text: &str| ServerMessage::Conversation {
            session: SessionId(3),
            updates: vec![Update::Text { text: text.into() }],
        };
        // Lo que llega antes que la respuesta ya viene en ella.
        send(&mut model, update("perdido"));
        let conversation = Conversation::default();
        let id = asked.last().unwrap().id;
        reply(&mut model, id, Ok(Reply::Conversation { conversation }));
        send(&mut model, update("ho\u{202e}la"));
        let talk = model.open.as_ref().unwrap().conversation.as_ref().unwrap();
        assert_eq!(talk.entries, [Entry::Agent { text: "ho‹U+202E›la".into() }]);

        send(&mut model, ServerMessage::Session { session: session(Some("c1")) });
        let asked = sent();
        assert!(matches!(asked[0].command, Command::ReadSessionDiff { .. }));
        model.deliver_session(Delivery::Merge);
        assert!(sent().is_empty(), "aún no se han visto los cambios");
        let diff = |commit: &str| Reply::Diff {
            commit: commit.into(),
            text: "+a".into(),
            truncated: false,
        };
        reply(&mut model, asked[0].id, Ok(diff("c1")));
        send(&mut model, ServerMessage::Session { session: session(Some("c2")) });
        let asked = sent();
        model.deliver_session(Delivery::Merge);
        assert!(sent().is_empty(), "lo visto ya no es lo que hay");
        reply(&mut model, asked[0].id, Ok(diff("c2")));
        model.deliver_session(Delivery::Merge);
        assert!(matches!(&sent()[0].command, Command::Deliver { commit, .. } if commit == "c2"));

        send(&mut model, ServerMessage::SessionClosed { session: SessionId(3) });
        assert_eq!(model.view, View::NewSession);
    }

    #[test]
    fn a_session_belongs_to_a_project_or_stands_alone() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, m| model.receive(Incoming::Message(m));
        let id = ProjectId(7);
        let project =
            Project { id, name: "Pa\u{202e}gos".into(), repo: "/r".into(), created_at: 0 };
        rx.try_iter().for_each(drop);
        model.show(View::NewProject);
        model.create_project("Pagos".into(), "/r".into());
        let asked = sent(&rx);
        send(&mut model, ServerMessage::Project { project });
        reply(&mut model, asked[0].id, Ok(Reply::ProjectCreated { project: id }));
        assert_eq!((model.view, &model.creating), (View::Project(id), &Create::Created));
        assert_eq!(model.project(id).unwrap().name, "Pa‹U+202E›gos");

        let inside = Session { project: Some(id), ..session(None) };
        let alone = Session { id: SessionId(4), ..session(None) };
        for session in [inside, alone] {
            send(&mut model, ServerMessage::Session { session });
        }
        let ids = |project| model.sessions_of(project).map(|s| s.id.0).collect::<Vec<_>>();
        assert_eq!((ids(Some(id)), ids(None)), (vec![3], vec![4]));
        model.open_session(SessionId(3));
        send(&mut model, ServerMessage::SessionClosed { session: SessionId(3) });
        assert_eq!(model.view, View::Project(id), "al cerrarla se vuelve a su proyecto");
        send(&mut model, ServerMessage::ProjectRemoved { project: id });
        assert_eq!(model.view, View::Home);
    }

    #[test]
    fn a_message_cut_by_the_connection_is_kept_until_it_is_known_to_have_arrived() {
        for arrives in [false, true] {
            let (mut model, _rx) = model(at_gate("aaa1"));
            model.receive(Incoming::Message(ServerMessage::Session { session: session(None) }));
            let id = SessionId(3);
            let person = |text: &str| Entry::Person { text: text.into() };
            let read = |model: &mut Model, entries: Vec<Entry>| {
                let ask = |p: &Pending| matches!(p, Pending::Conversation { .. });
                let asked = model.pending.iter().find(|(_, p)| ask(p)).unwrap();
                let conversation = Conversation { entries: entries.into(), forgotten: 0 };
                let result = Ok(Reply::Conversation { conversation });
                let reply = ServerMessage::Reply { id: *asked.0, result };
                model.receive(Incoming::Message(reply));
            };
            model.open_session(id);
            read(&mut model, vec![person("sigue")]);
            assert!(model.say(id, "sigue".into()));
            model.receive(Incoming::Status(Status::Offline("corte".into())));
            assert_eq!(model.unsent, [(id, "sigue".into())]);
            assert!(model.notice.as_ref().unwrap().error);

            // El «sigue» de antes no cuenta como el que se acaba de enviar.
            model.receive(Incoming::Status(Status::Online));
            model.open_session(id);
            let after = if arrives { vec![person("sigue"); 2] } else { vec![person("sigue")] };
            read(&mut model, after);
            assert_eq!((model.unsent.is_empty(), model.arrived.len()), (arrives, arrives as usize));
        }
    }

    #[test]
    fn late_branches_of_another_place_are_ignored() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let place = |path: &str| Place::Folder { repo: path.into() };
        let reply = |name: &str| {
            let branch = Branch { name: name.into(), worktree: None };
            Ok(Reply::Branches { current: Some(name.into()), branches: vec![branch] })
        };
        model.read_branches(place("/uno"));
        model.read_branches(place("/dos"));
        let ids: Vec<_> = {
            let mut ids: Vec<_> = model.pending.keys().copied().collect();
            ids.sort();
            ids[ids.len() - 2..].to_vec()
        };
        model.receive(Incoming::Message(ServerMessage::Reply { id: ids[1], result: reply("dos") }));
        model.receive(Incoming::Message(ServerMessage::Reply { id: ids[0], result: reply("uno") }));
        let found = model.branches.as_ref().unwrap();
        assert_eq!((found.current.as_deref(), &found.note), (Some("dos"), &None));
    }

    #[test]
    fn only_github_links_open() {
        assert!(github_url("https://github.com/a/b/pull/1"));
        for bad in [
            "http://github.com/a",
            "https://github.com.evil.io/",
            "https://github.com/",
            "https://github.com/a b",
            "file:///etc/passwd",
        ] {
            assert!(!github_url(bad), "{bad}");
        }
    }
}
