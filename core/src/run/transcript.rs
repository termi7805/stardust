use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use super::{Id, Outcome, Rejected, amount};
use crate::{Attachment, Failure, MAX_ATTACHMENTS, Notice, ToolKind};

pub const MAX_ENTRY_BYTES: usize = 64 * 1024;
pub const MAX_RESULT_BYTES: usize = 20 * 1024;
const MAX_BYTES: usize = 512 * 1024;
const MAX_TURNS: usize = 1000;
const ENTRY_OVERHEAD: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: Id,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Person {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<Attachment>,
    },
    Agent {
        text: String,
    },
    Tool {
        kind: ToolKind,
        tool: String,
        detail: String,
        started_at: Option<u64>,
        ended: Option<ToolEnd>,
    },
    Problem {
        failure: Failure,
    },
    Note {
        notice: Notice,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEnd {
    pub at: Option<u64>,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub number: u32,
    pub first: u64,
    pub started_at: u64,
    pub ended: Option<TurnEnd>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnEnd {
    pub at: u64,
    pub outcome: Outcome,
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Write {
    Entry { position: u64, id: Id, change: Change },
    TurnStarted { turn: u32, at: u64 },
    TurnEnded { turn: u32, at: u64, outcome: Outcome, cost_usd: Option<f64> },
    Finished { at: u64, outcome: Outcome, result: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    Add { content: Content },
    Text { offset: u64, text: String },
    ToolEnded { end: ToolEnd },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub first: u64,
    pub turns: VecDeque<Turn>,
    pub entries: VecDeque<Entry>,
    pub result: Option<String>,
}

impl Content {
    fn len(&self) -> usize {
        match self {
            Self::Person { text, files } => {
                let file = |f: &Attachment| f.name.len() + f.path.as_os_str().len();
                text.len() + files.iter().map(|f| ENTRY_OVERHEAD + file(f)).sum::<usize>()
            }
            Self::Agent { text } => text.len(),
            Self::Tool { tool, detail, .. } => tool.len() + detail.len(),
            Self::Problem { failure } => failure.to_string().len(),
            Self::Note { notice } => format!("{notice:?}").len(),
        }
    }

    fn continues(&self, before: &Self) -> bool {
        match (self, before) {
            (Self::Agent { text }, Self::Agent { text: before }) => text.starts_with(before),
            (
                Self::Tool { kind, tool, detail, .. },
                Self::Tool { kind: old_kind, tool: old_tool, detail: old_detail, .. },
            ) => (kind, tool, detail) == (old_kind, old_tool, old_detail),
            _ => self == before,
        }
    }
}

impl Entry {
    fn len(&self) -> usize {
        ENTRY_OVERHEAD + self.id.as_str().len() + self.content.len()
    }
}

impl Transcript {
    pub fn next(&self) -> u64 {
        self.first + self.entries.len() as u64
    }

    pub fn write(&mut self, write: Write) -> Result<bool, Rejected> {
        let news = self.has_news(&write)?;
        if news {
            self.perform(write);
        }
        Ok(news)
    }

    pub(super) fn has_news(&self, write: &Write) -> Result<bool, Rejected> {
        match write {
            Write::Entry { position, id, change } => self.changes_entry(*position, id, change),
            Write::TurnStarted { turn, .. } => {
                let last = self.turns.back();
                let next = last.map_or(1, |t| t.number.saturating_add(1));
                match *turn {
                    turn if turn == 0 || turn > next => {
                        Err(Rejected::Gap { expected: next.into() })
                    }
                    turn if turn < next => Ok(false),
                    _ if last.is_some_and(|t| t.ended.is_none()) => Err(Rejected::StillOpen),
                    _ => Ok(true),
                }
            }
            Write::TurnEnded { turn, outcome, cost_usd, .. } => {
                let last = self.turns.back().ok_or(Rejected::NotStarted)?;
                if *turn == 0 || *turn > last.number {
                    return Err(Rejected::Gap { expected: last.number.into() });
                }
                if *outcome == Outcome::Skipped {
                    return Err(Rejected::Conflict);
                }
                amount(*cost_usd)?;
                Ok(*turn == last.number && last.ended.is_none())
            }
            Write::Finished { result, .. } => {
                fits(result.len(), MAX_RESULT_BYTES)?;
                Ok(self.result.is_none())
            }
        }
    }

    fn changes_entry(&self, position: u64, id: &Id, change: &Change) -> Result<bool, Rejected> {
        let next = self.next();
        if position < self.first {
            return Ok(false);
        }
        let Some(entry) = self.entries.get((position - self.first) as usize) else {
            let Change::Add { content } = change else {
                return Err(Rejected::Gap { expected: next });
            };
            if position != next {
                return Err(Rejected::Gap { expected: next });
            }
            if self.entries.iter().any(|e| e.id == *id) {
                return Err(Rejected::Conflict);
            }
            fits(content.len(), MAX_ENTRY_BYTES)?;
            if let Content::Person { files, .. } = content
                && files.len() > MAX_ATTACHMENTS
            {
                return Err(Rejected::TooMany { max: MAX_ATTACHMENTS as u32 });
            }
            return Ok(true);
        };
        if entry.id != *id {
            return Err(Rejected::Conflict);
        }
        match (change, &entry.content) {
            (Change::Add { content }, now) if now.continues(content) => Ok(false),
            (Change::Text { offset, text }, Content::Agent { text: now }) => {
                let new = unseen(now, *offset, text)?;
                fits(now.len() + new.len(), MAX_ENTRY_BYTES)?;
                Ok(!new.is_empty())
            }
            (Change::ToolEnded { .. }, Content::Tool { ended, .. }) => Ok(ended.is_none()),
            _ => Err(Rejected::Conflict),
        }
    }

    pub(super) fn perform(&mut self, write: Write) {
        match write {
            Write::Entry { position, id, change } => self.change_entry(position, id, change),
            Write::TurnStarted { turn, at } => {
                let first = self.next();
                self.turns.push_back(Turn { number: turn, first, started_at: at, ended: None });
            }
            Write::TurnEnded { at, outcome, cost_usd, .. } => {
                self.stop_tools(at);
                self.end_turn(at, outcome, cost_usd);
            }
            Write::Finished { at, outcome, result } => {
                self.stop_tools(at);
                self.end_turn(at, outcome, None);
                self.result = Some(result);
            }
        }
        self.trim();
    }

    fn change_entry(&mut self, position: u64, id: Id, change: Change) {
        let at = position.saturating_sub(self.first) as usize;
        match (change, self.entries.get_mut(at).map(|e| &mut e.content)) {
            (Change::Add { content }, None) => self.entries.push_back(Entry { id, content }),
            (Change::Text { offset, text }, Some(Content::Agent { text: now })) => {
                if let Ok(new) = unseen(now, offset, &text) {
                    now.push_str(new);
                }
            }
            (Change::ToolEnded { end }, Some(Content::Tool { started_at, ended, .. })) => {
                let at = end.at.map(|at| at.max(started_at.unwrap_or_default()));
                *ended = Some(ToolEnd { at, ..end });
            }
            _ => {}
        }
    }

    fn stop_tools(&mut self, now: u64) {
        for entry in &mut self.entries {
            if let Content::Tool { started_at, ended: ended @ None, .. } = &mut entry.content {
                let at = Some(now.max(started_at.unwrap_or_default()));
                *ended = Some(ToolEnd { at, failed: true });
            }
        }
    }

    fn end_turn(&mut self, at: u64, outcome: Outcome, cost_usd: Option<f64>) {
        if let Some(turn) = self.turns.back_mut().filter(|t| t.ended.is_none()) {
            let at = at.max(turn.started_at);
            turn.ended = Some(TurnEnd { at, outcome, cost_usd });
        }
    }

    fn trim(&mut self) {
        let mut bytes: usize = self.entries.iter().map(Entry::len).sum();
        while bytes > MAX_BYTES
            && self.entries.len() > 1
            && let Some(old) = self.entries.pop_front()
        {
            bytes -= old.len();
            self.first += 1;
        }
        while self.turns.len() > MAX_TURNS
            || self.turns.get(1).is_some_and(|next| next.first <= self.first && self.first > 0)
        {
            self.turns.pop_front();
        }
    }
}

fn fits(len: usize, max: usize) -> Result<(), Rejected> {
    if len > max { Err(Rejected::TooLong { max: max as u32 }) } else { Ok(()) }
}

fn unseen<'a>(now: &str, offset: u64, text: &'a str) -> Result<&'a str, Rejected> {
    let gap = Rejected::Gap { expected: now.len() as u64 };
    let seen = usize::try_from(offset).ok().and_then(|at| now.as_bytes().get(at..)).ok_or(gap)?;
    let common = seen.len().min(text.len());
    if seen[..common] != text.as_bytes()[..common] {
        return Err(Rejected::Conflict);
    }
    text.get(common..).ok_or(Rejected::Conflict)
}
