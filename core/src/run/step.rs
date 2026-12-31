use std::fmt;

use serde::{Deserialize, Serialize};

use super::{Rejected, Transcript, Turn};
use crate::{DiffStat, Engine, Failure, NodeId, WorktreeId};

const MAX_ID_BYTES: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn chat() -> Self {
        Self("chat".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = Rejected;

    fn try_from(s: String) -> Result<Self, Rejected> {
        let valid =
            (1..=MAX_ID_BYTES).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic());
        if valid { Ok(Self(s)) } else { Err(Rejected::BadId) }
    }
}

impl TryFrom<&str> for Id {
    type Error = Rejected;

    fn try_from(s: &str) -> Result<Self, Rejected> {
        s.to_owned().try_into()
    }
}

impl From<&NodeId> for Id {
    fn from(node: &NodeId) -> Self {
        Self(node.to_string())
    }
}

impl From<u64> for Id {
    fn from(number: u64) -> Self {
        Self(number.to_string())
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Agent,
    Command,
    Gate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    pub step: Id,
    pub attempt: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepInfo {
    pub id: Id,
    pub parent: Option<Parent>,
    pub name: String,
    pub kind: StepKind,
    pub engine: Option<Engine>,
    pub worktree: Option<WorktreeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(flatten)]
    pub info: StepInfo,
    pub attempts: Vec<Attempt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    Stopped,
    Failed,
    Limit,
    Skipped,
}

impl Outcome {
    pub fn after(error: &Failure) -> Self {
        if error.is_limit() { Self::Limit } else { Self::Failed }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Working,
    Waiting,
    Ended(Outcome),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub number: u32,
    pub started_at: Option<u64>,
    pub ended: Option<End>,
    pub turn: Option<Turn>,
    pub model: Option<String>,
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub log_lines: u64,
    pub changes: Option<Changes>,
    pub needs: Vec<Need>,
    #[serde(skip)]
    pub(super) transcript: Option<Transcript>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub at: u64,
    pub outcome: Outcome,
    pub error: Option<Failure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub commit: String,
    pub diff: DiffStat,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub id: Id,
    #[serde(default)]
    pub at: u64,
    pub ask: Ask,
    #[serde(default)]
    pub settled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Ask {
    Questions {
        questions: Vec<String>,
    },
    Approve {
        commit: Option<String>,
    },
    Permission {
        tool: String,
        detail: String,
        #[serde(default)]
        allow_session: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub from: Id,
    pub to: Id,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl Attempt {
    pub(super) fn new(number: u32) -> Self {
        Self {
            number,
            started_at: None,
            ended: None,
            turn: None,
            model: None,
            tokens: None,
            cost_usd: None,
            log_lines: 0,
            changes: None,
            needs: vec![],
            transcript: Some(Transcript::default()),
        }
    }

    pub fn transcript(&self) -> Option<&Transcript> {
        self.transcript.as_ref()
    }

    pub fn status(&self) -> Status {
        if let Some(end) = &self.ended {
            Status::Ended(end.outcome)
        } else if self.started_at.is_none() {
            Status::Pending
        } else if self.needs.iter().any(|n| !n.settled) {
            Status::Waiting
        } else {
            let turn = self.turn.and_then(|turn| turn.ended);
            turn.map_or(Status::Working, |end| Status::Ended(end.outcome))
        }
    }
}

impl Step {
    pub fn current(&self) -> Option<&Attempt> {
        self.attempts.last()
    }

    pub fn status(&self) -> Status {
        self.current().map_or(Status::Pending, Attempt::status)
    }

    pub fn is_over(&self) -> bool {
        self.current().is_some_and(|a| a.ended.is_some())
    }

    pub fn tokens(&self) -> Option<u64> {
        self.attempts.iter().filter_map(|a| a.tokens).reduce(u64::saturating_add)
    }

    pub fn cost_usd(&self) -> Option<f64> {
        self.attempts.iter().filter_map(|a| a.cost_usd).reduce(|a, b| a + b)
    }

    pub(super) fn number(&self) -> u32 {
        self.current().map_or(1, |a| a.number)
    }
}
