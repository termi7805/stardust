use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    Access, Backend, Conversation, DeliveryKind, Engine, Event, Failure, Job, JobId, JobSpec,
    NodeId, Place, Project, ProjectDefaults, ProjectId, Session, SessionId, Update, UsageRead,
    Worktree, WorktreeId,
};

pub const VERSION: u32 = 19;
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
    Create {
        spec: JobSpec,
    },
    Approve {
        job: JobId,
        node: NodeId,
        commit: String,
    },
    Reject {
        job: JobId,
        node: NodeId,
        reason: String,
    },
    Retry {
        job: JobId,
        node: NodeId,
    },
    Cancel {
        job: JobId,
    },
    Discard {
        job: JobId,
    },
    Directive {
        job: JobId,
        node: NodeId,
        text: String,
    },
    Answer {
        job: JobId,
        node: NodeId,
        text: String,
    },
    Backends,
    Models {
        backend: Backend,
    },
    Usage {
        backend: Backend,
    },
    ReadIssue {
        repo: PathBuf,
        number: u64,
    },
    ReadLog {
        job: JobId,
        node: NodeId,
        start: u64,
        count: u32,
    },
    ReadDiff {
        job: JobId,
        node: NodeId,
    },
    CreateProject {
        name: String,
        repo: PathBuf,
    },
    CloneProject {
        name: String,
        source: String,
        dest: PathBuf,
    },
    CancelClone {
        dest: PathBuf,
    },
    UpdateProject {
        project: ProjectId,
        name: String,
        defaults: ProjectDefaults,
    },
    RemoveProject {
        project: ProjectId,
    },
    Branches {
        place: Place,
    },
    OpenSession {
        place: Place,
        base: Option<String>,
        new_worktree: bool,
        engine: Engine,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<PathBuf>,
    },
    ReadConversation {
        session: SessionId,
    },
    ReadSubagent {
        session: SessionId,
        subagent: String,
    },
    LeaveSubagent,
    Say {
        session: SessionId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<PathBuf>,
    },
    Interrupt {
        session: SessionId,
    },
    SetEngine {
        session: SessionId,
        engine: Engine,
    },
    RenameSession {
        session: SessionId,
        title: String,
    },
    ArchiveSession {
        session: SessionId,
        archived: bool,
    },
    DeleteSession {
        session: SessionId,
    },
    ReadWorktreeDiff {
        worktree: WorktreeId,
    },
    Deliver {
        worktree: WorktreeId,
        commit: String,
        kind: DeliveryKind,
    },
    RetireWorktree {
        worktree: WorktreeId,
    },
    DiscardWorktree {
        worktree: WorktreeId,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Created {
        job: JobId,
    },
    State {
        jobs: Vec<Job>,
        events: Vec<Event>,
        system: System,
        sessions: Vec<Session>,
        projects: Vec<Project>,
        worktrees: Vec<Worktree>,
        commands: Vec<AgentCommands>,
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
    Subagent {
        conversation: Conversation,
        offered: bool,
    },
    Backends {
        backends: Vec<BackendInfo>,
    },
    Models {
        models: Vec<ModelInfo>,
    },
    Usage {
        read: UsageRead,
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
    pub problem: Option<Failure>,
    #[serde(default)]
    pub session_problem: Option<Failure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub label: String,
    pub older: bool,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
}

impl ModelInfo {
    pub fn new(name: impl Into<String>, label: impl Into<String>, older: bool) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            older,
            access: Access::Unknown,
            efforts: vec![],
            default_effort: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommand {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommands {
    pub backend: Backend,
    pub repo: PathBuf,
    pub commands: Vec<AgentCommand>,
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
    pub running_nodes: u32,
    pub max_running: u32,
    pub available_mb: u64,
    pub total_mb: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello { version: u32 },
    Reply { id: u64, result: Result<Reply, Failure> },
    Job { job: Job },
    Discarded { job: JobId },
    Project { project: Project },
    ProjectRemoved { project: ProjectId },
    Cloning { dest: PathBuf, stage: CloneStage, percent: u8 },
    Session { session: Session },
    SessionDeleted { session: SessionId },
    Worktree { worktree: Worktree },
    WorktreeRemoved { worktree: WorktreeId },
    Conversation { session: SessionId, updates: Vec<Update> },
    Subagent { session: SessionId, subagent: String, updates: Vec<Update> },
    Commands { offered: AgentCommands },
    Event { event: Event },
    System { system: System },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_format_is_stable() {
        let json = r#"{"id":7,"command":{"type":"approve","job":1,"node":"gate","commit":"abc"}}"#;
        let req: Request = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&req).unwrap(), json);
    }

    #[test]
    fn job_round_trips() {
        let spec = crate::test_spec();
        let job = Job::new(JobId(1), spec, 0).unwrap();
        let json = serde_json::to_string(&ServerMessage::Job { job: job.clone() });
        let ServerMessage::Job { job: back } = serde_json::from_str(&json.unwrap()).unwrap() else {
            panic!()
        };
        assert_eq!(back, job);
    }
}
