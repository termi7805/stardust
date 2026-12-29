use serde::{Deserialize, Serialize};

use crate::{Spent, run::Outcome};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Write,
    Run,
    Search,
    Fetch,
    Subagent,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub kind: ToolKind,
    pub tool: String,
    pub detail: String,
    pub started_at: Option<u64>,
    pub ended: Option<ToolEnd>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub asked: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEnd {
    pub at: Option<u64>,
    pub failed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

impl ToolEnd {
    pub fn new(at: Option<u64>, failed: bool) -> Self {
        Self { at, failed, stopped: false }
    }

    pub fn after(at: Option<u64>, outcome: Outcome) -> Self {
        let failed = outcome != Outcome::Done;
        Self { at, failed, stopped: outcome == Outcome::Stopped }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolStep {
    pub id: String,
    #[serde(flatten)]
    pub call: ToolCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<Spent>,
}

impl ToolStep {
    pub fn brief(&self) -> Self {
        let call = ToolCall { asked: String::new(), ..self.call.clone() };
        Self { call, ..self.clone() }
    }
}

impl ToolCall {
    pub fn failed(&self) -> Option<bool> {
        self.ended.map(|end| end.failed)
    }

    pub fn stopped(&self) -> bool {
        self.ended.is_some_and(|end| end.stopped)
    }

    pub fn end(&mut self, end: ToolEnd) {
        if self.ended.is_none() {
            let at = end.at.map(|at| at.max(self.started_at.unwrap_or_default()));
            self.ended = Some(ToolEnd { at, ..end });
        }
    }

    pub fn ask(&mut self, offset: u64, text: &str) {
        if self.asked.len() as u64 == offset {
            self.asked.push_str(text);
        }
    }

    pub fn stop(&mut self, at: u64, outcome: Outcome) {
        let stopped = outcome == Outcome::Stopped;
        self.end(ToolEnd { at: Some(at), failed: true, stopped });
    }
}
