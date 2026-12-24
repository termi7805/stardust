use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    Access, Backend, Conversation, Delivery, Engine, Event, NodeId, Place, Project, ProjectId,
    Session, SessionId, Update, Workflow, WorkflowId, WorkflowSpec,
};

pub const VERSION: u32 = 6;
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LOG_LINES: u32 = 1000;

pub fn socket_path(xdg_runtime_dir: &std::path::Path) -> PathBuf {
    xdg_runtime_dir.join("stardust").join("stardustd.sock")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub command: Command,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Subscribe,
    Create { spec: WorkflowSpec },
    Approve { workflow: WorkflowId, node: NodeId, commit: String },
    Reject { workflow: WorkflowId, node: NodeId, reason: String },
    Retry { workflow: WorkflowId, node: NodeId },
    Cancel { workflow: WorkflowId },
    Discard { workflow: WorkflowId },
    SetRunning { running: bool },
    Directive { workflow: WorkflowId, node: NodeId, text: String },
    Answer { workflow: WorkflowId, node: NodeId, text: String },
    Backends,
    Models { backend: Backend },
    ReadIssue { repo: PathBuf, number: u64 },
    ReadLog { workflow: WorkflowId, node: NodeId, start: u64, count: u32 },
    ReadDiff { workflow: WorkflowId, node: NodeId },
    CreateProject { name: String, repo: PathBuf },
    CloneProject { name: String, source: String, dest: PathBuf },
    CancelClone { dest: PathBuf },
    RenameProject { project: ProjectId, name: String },
    RemoveProject { project: ProjectId },
    Branches { place: Place },
    OpenSession { place: Place, base: Option<String>, engine: Engine, text: String },
    ReadConversation { session: SessionId },
    Say { session: SessionId, text: String },
    Interrupt { session: SessionId },
    ReadSessionDiff { session: SessionId },
    Deliver { session: SessionId, commit: String, delivery: Delivery },
    CloseSession { session: SessionId },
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
        current: Option<String>,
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
    Diff {
        commit: String,
        text: String,
        truncated: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendInfo {
    pub backend: Backend,
    pub problem: Option<String>,
    #[serde(default)]
    pub session_problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub label: String,
    pub older: bool,
    #[serde(default)]
    pub access: Access,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    pub worktree: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneStage {
    Downloading,
    Unpacking,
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
    Hello { version: u32 },
    Reply { id: u64, result: Result<Reply, String> },
    Workflow { workflow: Workflow },
    Discarded { workflow: WorkflowId },
    Project { project: Project },
    ProjectRemoved { project: ProjectId },
    Cloning { dest: PathBuf, stage: CloneStage, percent: u8 },
    Session { session: Session },
    SessionClosed { session: SessionId },
    Conversation { session: SessionId, updates: Vec<Update> },
    Event { event: Event },
    System { system: System },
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
