use super::{Change, Content, Id, MAX_ENTRY_BYTES, Outcome, Transcript, Write};
use crate::{ToolCall, ToolEnd, ToolKind, split_text};

const MAX_SUBAGENTS: usize = 50;

impl Transcript {
    pub fn adding(&self, content: Content) -> Write {
        let position = self.next();
        Write::Entry { position, id: position.into(), change: Change::Add { content } }
    }

    pub fn saying(&self, text: &str) -> Vec<Write> {
        let mut writes = vec![];
        let (mut position, mut rest) = (self.next(), text);
        match self.entries.back() {
            Some(entry) if let Content::Agent { text: said } = &entry.content => {
                let room = MAX_ENTRY_BYTES.saturating_sub(said.len());
                let (now, left) = split_text(rest, room);
                if !now.is_empty() {
                    let change = Change::Text { offset: said.len() as u64, text: now.into() };
                    writes.push(Write::Entry {
                        position: position - 1,
                        id: entry.id.clone(),
                        change,
                    });
                }
                rest = left;
            }
            _ => rest = rest.trim_start(),
        }
        while !rest.is_empty() {
            let (now, left) = split_text(rest, MAX_ENTRY_BYTES);
            let change = Change::Add { content: Content::Agent { text: now.into() } };
            writes.push(Write::Entry { position, id: position.into(), change });
            (position, rest) = (position + 1, left);
        }
        writes
    }

    pub fn calling(&self, id: &str, call: ToolCall) -> Write {
        let position = self.next();
        let own = Id::try_from(id).ok().filter(|own| {
            !id.bytes().all(|b| b.is_ascii_digit()) && self.entries.iter().all(|e| e.id != *own)
        });
        let id = own.unwrap_or_else(|| position.into());
        Write::Entry { position, id, change: Change::Add { content: Content::Tool(call) } }
    }

    pub fn ending(&self, id: &Id, end: ToolEnd) -> Option<Write> {
        let (at, _) = self.open_tools().rfind(|(_, open)| *open == id)?;
        Some(self.end_at(at, end))
    }

    pub fn stopping(&self, at: u64) -> Vec<Write> {
        let end = ToolEnd { at: Some(at), failed: true };
        self.open_tools().map(|(entry, _)| self.end_at(entry, end)).collect()
    }

    pub fn starting(&self, at: u64) -> Write {
        Write::TurnStarted { turn: self.turns.back().map_or(1, |turn| turn.number + 1), at }
    }

    pub fn finishing(&self, outcome: Outcome, cost_usd: Option<f64>, at: u64) -> Option<Write> {
        let turn = self.turns.back().filter(|turn| turn.ended.is_none())?.number;
        Some(Write::TurnEnded { turn, at, outcome, cost_usd })
    }

    pub fn subagents(&self) -> impl Iterator<Item = (&Id, &ToolCall)> {
        let start = self.turns.back().map_or(0, |turn| turn.first.saturating_sub(self.first));
        let entries = self.entries.iter().skip(start as usize);
        let working = entries.filter_map(|entry| match &entry.content {
            Content::Tool(call) if call.kind == ToolKind::Subagent && call.ended.is_none() => {
                Some((&entry.id, call))
            }
            _ => None,
        });
        working.take(MAX_SUBAGENTS)
    }

    fn open_tools(&self) -> impl DoubleEndedIterator<Item = (usize, &Id)> {
        self.entries.iter().enumerate().filter_map(|(at, entry)| match &entry.content {
            Content::Tool(call) if call.ended.is_none() => Some((at, &entry.id)),
            _ => None,
        })
    }

    fn end_at(&self, at: usize, end: ToolEnd) -> Write {
        let (position, id) = (self.first + at as u64, self.entries[at].id.clone());
        Write::Entry { position, id, change: Change::ToolEnded { end } }
    }
}
