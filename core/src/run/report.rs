use std::{fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::{Changes, Id, Link, Need, Outcome, StepInfo, Write};
use crate::{Failure, PermissionDecision, PermissionMode, ProjectId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Abilities {
    pub say: bool,
    pub interrupt: bool,
    pub answer: bool,
    pub approve: bool,
    pub decide: bool,
    pub retry: bool,
    pub cancel: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Report {
    Title {
        title: String,
    },
    Project {
        project: Option<ProjectId>,
    },
    Archived {
        archived: bool,
    },
    Mode {
        mode: PermissionMode,
        #[serde(default)]
        own: bool,
    },
    Connected {
        can: Abilities,
    },
    Disconnected,
    Step {
        step: StepInfo,
    },
    Link {
        link: Link,
    },
    Queued {
        step: Id,
        attempt: u32,
    },
    Started {
        step: Id,
        attempt: u32,
        #[serde(default)]
        at: u64,
    },
    Progress {
        step: Id,
        attempt: u32,
        model: Option<String>,
        tokens: Option<u64>,
        cost_usd: Option<f64>,
        log_lines: Option<u64>,
    },
    Changes {
        step: Id,
        attempt: u32,
        changes: Changes,
    },
    Need {
        step: Id,
        attempt: u32,
        need: Need,
    },
    Settled {
        step: Id,
        attempt: u32,
        need: Id,
    },
    Write {
        step: Id,
        attempt: u32,
        write: Write,
    },
    Ended {
        step: Id,
        attempt: u32,
        #[serde(default)]
        at: u64,
        outcome: Outcome,
        error: Option<Failure>,
        #[serde(default)]
        result: String,
    },
    Closed {
        #[serde(default)]
        at: u64,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Applied {
    pub outline: bool,
    pub writes: Vec<Written>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub step: Id,
    pub attempt: u32,
    pub write: Write,
}

impl Applied {
    pub(super) const NOTHING: Self = Self { outline: false, writes: vec![] };
    pub(super) const OUTLINE: Self = Self { outline: true, writes: vec![] };

    pub fn changed(&self) -> bool {
        self.outline || !self.writes.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rejected {
    BadMessage,
    BadId,
    BadText,
    BadAmount,
    BadCommit,
    TooLong { max: u32 },
    TooMany { max: u32 },
    UnknownStep(Id),
    UnknownNeed(Id),
    Cycle,
    Gap { expected: u64 },
    OldAttempt,
    NotStarted,
    StillOpen,
    Ended,
    Closed,
    Conflict,
    NotAllowed,
    NotLoaded,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Rejected {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Order {
    Say {
        step: Id,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<PathBuf>,
    },
    Interrupt {
        step: Id,
    },
    Answer {
        step: Id,
        need: Id,
        text: String,
    },
    Approve {
        step: Id,
        need: Id,
        commit: Option<String>,
    },
    Reject {
        step: Id,
        need: Id,
        reason: String,
    },
    Decide {
        step: Id,
        need: Id,
        decision: PermissionDecision,
    },
    Retry {
        step: Id,
    },
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    Unsupported,
    Disconnected,
    Closed,
    UnknownStep(Id),
    NotWorking,
    StillWorking,
    NotWaiting,
    CommitChanged,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Refused {}
