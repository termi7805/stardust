use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    Access, Backend, DeliveryKind, Engine, Event, Failure, JobSpec, ModeSupport, PermissionMode,
    Place, Project, ProjectDefaults, ProjectId, ProjectTask, Queue, QueueChange, SecurityDefault,
    SessionId, TaskKind, UsageRead, Worktree, WorktreeId,
    run::{Id, Order, Outline, RunId, Transcript, Write},
    watch::Group,
};

pub const VERSION: u32 = 32;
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
    Order {
        run: RunId,
        order: Order,
    },
    Secure {
        run: RunId,
        attempts: Option<u8>,
    },
    Rename {
        run: RunId,
        title: String,
    },
    Archive {
        run: RunId,
        archived: bool,
    },
    Delete {
        run: RunId,
    },
    SetEngine {
        run: RunId,
        step: Id,
        engine: Engine,
    },
    Instruct {
        run: RunId,
        step: Id,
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
        run: RunId,
        step: Id,
        start: u64,
        count: u32,
    },
    ReadDiff {
        run: RunId,
        step: Id,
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
    SetSecurityDefault {
        security: SecurityDefault,
    },
    SetPermissionDefault {
        mode: PermissionMode,
    },
    SetMode {
        run: RunId,
        mode: Option<PermissionMode>,
    },
    RemoveProject {
        project: ProjectId,
    },
    Branches {
        place: Place,
    },
    Open {
        place: Place,
        base: Option<String>,
        new_worktree: bool,
        engine: Engine,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<PermissionMode>,
    },
    Queue {
        run: RunId,
        change: QueueChange,
    },
    Follow {
        run: RunId,
        step: Id,
    },
    Leave {
        run: RunId,
        step: Id,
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
    StartTask {
        session: SessionId,
        kind: TaskKind,
        command: String,
    },
    StopTask {
        session: SessionId,
        kind: TaskKind,
    },
    SkipSetup {
        session: SessionId,
    },
    ReadOutput {
        session: SessionId,
        kind: TaskKind,
        run: u32,
        start: u64,
    },
    ForgetWatched {
        only_texts: bool,
        #[serde(default)]
        backend: Option<Backend>,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Created {
        run: RunId,
    },
    State {
        events: Vec<Event>,
        system: System,
        runs: Vec<Outline>,
        projects: Vec<Project>,
        worktrees: Vec<Worktree>,
        commands: Vec<AgentCommands>,
        tasks: Vec<ProjectTask>,
        security: SecurityDefault,
        #[serde(default)]
        permission_mode: PermissionMode,
        watched: Vec<Group>,
    },
    ProjectCreated {
        project: ProjectId,
    },
    Transcript {
        attempt: u32,
        transcript: Transcript,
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
    #[serde(default)]
    pub modes: Vec<ModeSupport>,
    #[serde(default)]
    pub shared_session: bool,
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
    Project { project: Project },
    ProjectRemoved { project: ProjectId },
    SecurityDefault { security: SecurityDefault },
    PermissionDefault { mode: PermissionMode },
    Cloning { dest: PathBuf, stage: CloneStage, percent: u8 },
    Run(Outline),
    RunRemoved { run: RunId },
    Writes { run: RunId, step: Id, attempt: u32, writes: Vec<Write> },
    Queue { run: RunId, queue: Queue },
    Worktree { worktree: Worktree },
    WorktreeRemoved { worktree: WorktreeId },
    Task { task: ProjectTask },
    Commands { offered: AgentCommands },
    Watched { group: Group },
    WatchedRemoved { group: u32 },
    Event { event: Event },
    System { system: System },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_format_is_stable() {
        let json = concat!(
            r#"{"id":7,"command":{"type":"order","run":{"workflow":1},"#,
            r#""order":{"type":"approve","step":"gate","need":"2","commit":"abc"}}}"#
        );
        let req: Request = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&req).unwrap(), json);
    }
}
