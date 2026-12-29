use std::{collections::VecDeque, ops::Range};

use serde::{Deserialize, Serialize};

use super::{Id, Outcome, Rejected, amount};
use crate::{Attachment, Failure, MAX_ATTACHMENTS, Notice, ToolCall, ToolEnd};

pub const MAX_ENTRY_BYTES: usize = 64 * 1024;
pub const MAX_RESULT_BYTES: usize = 20 * 1024;
pub const MAX_TRANSCRIPT_BYTES: usize = 512 * 1024;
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
    Tool(ToolCall),
    Problem {
        failure: Failure,
    },
    Note {
        notice: Notice,
    },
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
    Entry {
        position: u64,
        id: Id,
        change: Change,
    },
    TurnStarted {
        turn: u32,
        #[serde(default)]
        at: u64,
    },
    TurnEnded {
        turn: u32,
        #[serde(default)]
        at: u64,
        outcome: Outcome,
        cost_usd: Option<f64>,
    },
    Finished {
        at: u64,
        outcome: Outcome,
        result: String,
    },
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
            Self::Tool(call) => call.tool.len() + call.detail.len() + call.asked.len(),
            Self::Problem { failure } => failure.to_string().len(),
            Self::Note { notice } => format!("{notice:?}").len(),
        }
    }

    fn continues(&self, before: &Self) -> bool {
        match (self, before) {
            (Self::Agent { text }, Self::Agent { text: before }) => text.starts_with(before),
            (Self::Tool(now), Self::Tool(old)) => {
                (now.kind, &now.tool, &now.detail) == (old.kind, &old.tool, &old.detail)
            }
            _ => self == before,
        }
    }
}

impl Entry {
    fn len(&self) -> usize {
        ENTRY_OVERHEAD + self.id.as_str().len() + self.content.len()
    }
}

fn joined<'a>(said: impl Iterator<Item = (usize, bool, &'a str)>) -> Option<String> {
    let (mut all, mut last) = (String::new(), None);
    for (i, agent, text) in said {
        match last {
            None => {}
            Some((before, true, len)) if agent && before + 1 == i && len >= MAX_ENTRY_BYTES / 2 => {
            }
            Some(_) => {
                all.truncate(all.trim_end().len());
                all.push_str("\n\n");
            }
        }
        all.push_str(text);
        last = Some((i, agent, text.len()));
    }
    all.truncate(all.trim_end().len());
    (!all.is_empty()).then_some(all)
}

impl Transcript {
    pub fn head(&self) -> Self {
        let (turns, result) = (self.turns.clone(), self.result.clone());
        Self { first: self.first, turns, entries: VecDeque::new(), result }
    }

    pub fn next(&self) -> u64 {
        self.first + self.entries.len() as u64
    }

    pub fn is_working(&self) -> bool {
        self.turns.back().is_some_and(|turn| turn.ended.is_none())
    }

    pub fn entries_of(&self, turn: usize) -> Range<usize> {
        let at = |turn: &Turn| turn.first.saturating_sub(self.first) as usize;
        let start = self.turns.get(turn).map_or(self.entries.len(), at);
        start..self.turns.get(turn + 1).map_or(self.entries.len(), at)
    }

    pub fn turn_ending_at(&self, entry: usize) -> Option<&Turn> {
        let next = self.turns.iter().enumerate().position(|(i, _)| {
            let range = self.entries_of(i);
            !range.is_empty() && range.end == entry + 1
        })?;
        self.turns.get(next).filter(|t| t.ended.is_some())
    }

    pub fn said_in(&self, turn: &Turn) -> impl Iterator<Item = (usize, &str)> {
        let at = self.turns.iter().position(|t| t.first == turn.first);
        let range = at.map_or(0..0, |at| self.entries_of(at));
        range.filter_map(|i| match self.entries.get(i).map(|e| &e.content) {
            Some(Content::Agent { text }) if !text.trim().is_empty() => Some((i, text.as_str())),
            _ => None,
        })
    }

    pub fn reply(&self, first: u64) -> Option<String> {
        let turn = self.turns.iter().find(|t| t.first == first)?;
        joined(self.said_in(turn).map(|(i, text)| (i, true, text)))
    }

    pub fn conversation(&self) -> Option<String> {
        let said = self.entries.iter().enumerate().filter_map(|(i, entry)| match &entry.content {
            Content::Person { text, .. } => Some((i, false, text.as_str())),
            Content::Agent { text } => Some((i, true, text.as_str())),
            _ => None,
        });
        joined(said.filter(|(.., text)| !text.trim().is_empty()))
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
            (Change::ToolEnded { .. }, Content::Tool(call)) => Ok(call.ended.is_none()),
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
                self.stop_tools(at, outcome);
                self.end_turn(at, outcome, cost_usd);
            }
            Write::Finished { at, outcome, result } => {
                self.stop_tools(at, outcome);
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
            (Change::ToolEnded { end }, Some(Content::Tool(call))) => call.end(end),
            _ => {}
        }
    }

    fn stop_tools(&mut self, now: u64, outcome: Outcome) {
        for entry in &mut self.entries {
            if let Content::Tool(call) = &mut entry.content {
                call.stop(now, outcome);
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
        self.trim_to(MAX_TRANSCRIPT_BYTES);
    }

    pub fn trim_to(&mut self, max: usize) {
        let mut bytes: usize = self.entries.iter().map(Entry::len).sum();
        while bytes > max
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
