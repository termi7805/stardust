use serde::{Deserialize, Serialize};

use crate::Spent;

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEnd {
    pub at: Option<u64>,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolStep {
    pub id: String,
    #[serde(flatten)]
    pub call: ToolCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<Spent>,
}

impl ToolCall {
    pub fn failed(&self) -> Option<bool> {
        self.ended.map(|end| end.failed)
    }

    pub fn end(&mut self, end: ToolEnd) {
        if self.ended.is_none() {
            let at = end.at.map(|at| at.max(self.started_at.unwrap_or_default()));
            self.ended = Some(ToolEnd { at, ..end });
        }
    }

    pub fn stop(&mut self, at: u64) {
        self.end(ToolEnd { at: Some(at), failed: true });
    }
}
