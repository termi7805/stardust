use serde::{Deserialize, Serialize};

use crate::{Failure, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Setup,
    Start,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Stopping,
    Stopped,
    Ended { code: Option<i32> },
    Failed { failure: Failure },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTask {
    pub session: SessionId,
    pub kind: TaskKind,
    pub run: u32,
    pub command: String,
    pub port: Option<u16>,
    pub status: TaskStatus,
    pub waits: bool,
    pub lines: u64,
    pub started_at: u64,
    pub ended_at: Option<u64>,
}

impl ProjectTask {
    pub const PORT: &str = "PORT";

    pub fn new(session: SessionId, kind: TaskKind, run: u32, command: String, now: u64) -> Self {
        Self {
            session,
            kind,
            run,
            command,
            port: None,
            status: TaskStatus::Running,
            waits: false,
            lines: 0,
            started_at: now,
            ended_at: None,
        }
    }

    pub fn alive(&self) -> bool {
        matches!(self.status, TaskStatus::Running | TaskStatus::Stopping)
    }

    pub fn succeeded(&self) -> bool {
        self.status == TaskStatus::Ended { code: Some(0) }
    }
}
