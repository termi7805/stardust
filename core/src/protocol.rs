//! Protocolo entre `stardustd` y sus clientes: un JSON por línea sobre un socket Unix.
//!
//! El daemon envía [`ServerMessage::Hello`] al conectar. Tras [`Command::Subscribe`] envía
//! también cambios de workflows, eventos y estado del sistema.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    Access, Backend, Conversation, Delivery, Engine, Event, NodeId, Place, Project, ProjectId,
    Session, SessionId, Update, Workflow, WorkflowId, WorkflowSpec,
};

pub const VERSION: u32 = 6;
/// Longitud máxima de una línea; quien reciba una mayor debe cerrar la conexión.
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Líneas de log por petición.
pub const MAX_LOG_LINES: u32 = 1000;

/// `$XDG_RUNTIME_DIR/stardust/stardustd.sock`, en un directorio 0700. Sin ruta alternativa:
/// caer a `/tmp` permitiría a otro usuario suplantar al daemon.
pub fn socket_path(xdg_runtime_dir: &std::path::Path) -> PathBuf {
    xdg_runtime_dir.join("stardust").join("stardustd.sock")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    /// Elegido por el cliente; se repite en la respuesta.
    pub id: u64,
    pub command: Command,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Responde [`Reply::State`] y activa los avisos.
    Subscribe,
    Create {
        spec: WorkflowSpec,
    },
    /// `commit` es el que vio la persona: si el gate ya tiene otro, se rechaza la aprobación.
    Approve {
        workflow: WorkflowId,
        node: NodeId,
        commit: String,
    },
    Reject {
        workflow: WorkflowId,
        node: NodeId,
        reason: String,
    },
    Retry {
        workflow: WorkflowId,
        node: NodeId,
    },
    /// Detiene los nodos en marcha del workflow, que quedan como fallidos.
    Cancel {
        workflow: WorkflowId,
    },
    /// Olvida el workflow: detiene lo que esté en marcha y borra sus worktrees, ramas y logs. Lo ya
    /// entregado no se toca.
    Discard {
        workflow: WorkflowId,
    },
    /// En pausa no se lanzan nodos nuevos; los que están en marcha continúan.
    SetRunning {
        running: bool,
    },
    /// Instrucción para el siguiente intento del nodo; no interrumpe el actual.
    Directive {
        workflow: WorkflowId,
        node: NodeId,
        text: String,
    },
    /// Respuesta a las preguntas de un agente: añade la directiva y reintenta el nodo.
    Answer {
        workflow: WorkflowId,
        node: NodeId,
        text: String,
    },
    /// Qué herramientas de agente se pueden usar en este equipo.
    Backends,
    /// Qué modelos ofrece una herramienta con la cuenta de la persona. Puede tardar segundos.
    Models {
        backend: Backend,
    },
    /// Lee una issue de GitHub con `gh` para rellenar una tarea. Su texto no es de confianza.
    ReadIssue {
        repo: PathBuf,
        number: u64,
    },
    ReadLog {
        workflow: WorkflowId,
        node: NodeId,
        start: u64,
        count: u32,
    },
    /// Diff unificado del nodo; en un gate, todo lo que se fusionaría.
    ReadDiff {
        workflow: WorkflowId,
        node: NodeId,
    },
    /// `repo` debe ser un repositorio git que no sea ya de otro proyecto.
    CreateProject {
        name: String,
        repo: PathBuf,
    },
    /// Clona un repositorio de GitHub en `dest`, que no debe existir o estar vacía, y crea su
    /// proyecto. Responde al acabar; mientras, avisa con [`ServerMessage::Cloning`].
    CloneProject {
        name: String,
        /// Lo que entiende [`crate::GithubRepo::parse`].
        source: String,
        dest: PathBuf,
    },
    /// Detiene la clonación en `dest` y borra lo descargado. Quien la pidió recibe un error.
    CancelClone {
        dest: PathBuf,
    },
    RenameProject {
        project: ProjectId,
        name: String,
    },
    /// Olvida el proyecto. No toca su carpeta, y sus sesiones pasan a ser independientes.
    RemoveProject {
        project: ProjectId,
    },
    /// De qué ramas puede partir una sesión.
    Branches {
        place: Place,
    },
    /// Abre una sesión y le envía el primer mensaje.
    OpenSession {
        place: Place,
        /// Rama de la que parte y en la que se fusiona; `None`: la activa en esa carpeta.
        base: Option<String>,
        engine: Engine,
        text: String,
    },
    /// Responde [`Reply::Conversation`]; sus cambios posteriores llegan a quien se suscribió.
    ReadConversation {
        session: SessionId,
    },
    Say {
        session: SessionId,
        text: String,
    },
    /// Corta el turno en curso; la conversación sigue.
    Interrupt {
        session: SessionId,
    },
    /// Los cambios de la sesión respecto a su base.
    ReadSessionDiff {
        session: SessionId,
    },
    /// Entrega los cambios. `commit` es el que vio la persona.
    Deliver {
        session: SessionId,
        commit: String,
        delivery: Delivery,
    },
    /// Cierra la sesión y borra su worktree: lo no entregado se pierde.
    CloseSession {
        session: SessionId,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Created {
        workflow: WorkflowId,
    },
    State {
        workflows: Vec<Workflow>,
        events: Vec<Event>,
        system: System,
        sessions: Vec<Session>,
        projects: Vec<Project>,
    },
    ProjectCreated {
        project: ProjectId,
    },
    SessionOpened {
        session: SessionId,
    },
    Conversation {
        conversation: Conversation,
    },
    Backends {
        backends: Vec<BackendInfo>,
    },
    Models {
        models: Vec<ModelInfo>,
    },
    Branches {
        /// La activa en la carpeta, si hay.
        current: Option<String>,
        /// Primero las usadas hace menos. No incluye las de trabajo de Stardust.
        branches: Vec<Branch>,
    },
    Issue {
        title: String,
        body: String,
        url: String,
    },
    Log {
        start: u64,
        total: u64,
        lines: Vec<String>,
    },
    /// `commit` es el que se comparó: aprobar otro distinto sería aprobar algo no visto.
    Diff {
        commit: String,
        text: String,
        truncated: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendInfo {
    pub backend: Backend,
    /// Por qué no se puede usar (sin instalar, sin sesión…). `None` si está lista.
    pub problem: Option<String>,
    /// Lo mismo para conversar en una sesión, que puede pedir más.
    #[serde(default)]
    pub session_problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Como lo entiende la herramienta.
    pub name: String,
    pub label: String,
    /// Hay otro más reciente de la misma familia.
    pub older: bool,
    #[serde(default)]
    pub access: Access,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    /// Dónde está abierta: el checkout principal u otro worktree.
    pub worktree: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneStage {
    Downloading,
    Unpacking,
    /// Escribe los archivos de la rama principal.
    Writing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct System {
    pub running: bool,
    pub running_nodes: u32,
    pub max_running: u32,
    pub available_mb: u64,
    pub total_mb: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        version: u32,
    },
    Reply {
        id: u64,
        result: Result<Reply, String>,
    },
    /// Estado completo del workflow tras un cambio. Se agrupan cambios muy seguidos.
    Workflow {
        workflow: Workflow,
    },
    /// El workflow se ha descartado y ya no existe.
    Discarded {
        workflow: WorkflowId,
    },
    Project {
        project: Project,
    },
    ProjectRemoved {
        project: ProjectId,
    },
    /// Cómo va una clonación en marcha.
    Cloning {
        dest: PathBuf,
        stage: CloneStage,
        percent: u8,
    },
    Session {
        session: Session,
    },
    SessionClosed {
        session: SessionId,
    },
    Conversation {
        session: SessionId,
        updates: Vec<Update>,
    },
    Event {
        event: Event,
    },
    System {
        system: System,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_format_is_stable() {
        let json =
            r#"{"id":7,"command":{"type":"approve","workflow":1,"node":"gate","commit":"abc"}}"#;
        let req: Request = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&req).unwrap(), json);
    }

    #[test]
    fn workflow_round_trips() {
        let spec = crate::test_spec();
        let workflow = Workflow::new(WorkflowId(1), spec, 0).unwrap();
        let json = serde_json::to_string(&ServerMessage::Workflow { workflow: workflow.clone() });
        let ServerMessage::Workflow { workflow: back } =
            serde_json::from_str(&json.unwrap()).unwrap()
        else {
            panic!()
        };
        assert_eq!(back, workflow);
    }
}
