use std::{collections::VecDeque, fmt, ops::Range, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Engine, Failure, Notice, WorktreeId};

const MAX_BYTES: usize = 512 * 1024;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const ENTRY_OVERHEAD: usize = 64;
const MAX_SUBAGENTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u32);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Working,
    Done,
    Stopped,
    Failed,
    Limit,
}

impl SessionStatus {
    pub fn waiting(self) -> bool {
        self != Self::Working
    }

    pub fn after(error: Option<&Failure>) -> Self {
        const LIMIT: [&str; 5] =
            ["usage limit", "hit your limit", "out of credits", "quota", "resource_exhausted"];
        let Some(error) = error else { return Self::Done };
        let raw = error.raw().to_lowercase();
        if error.is_limit() || LIMIT.iter().any(|sign| raw.contains(sign)) {
            Self::Limit
        } else {
            Self::Failed
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    pub worktree: WorktreeId,
    pub engine: Engine,
    pub status: SessionStatus,
    #[serde(default)]
    pub archived: bool,
    pub model: Option<String>,
    pub cost_usd: f64,
    pub created_at: u64,
    #[serde(default)]
    pub subagents: Vec<Subagent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    pub id: String,
    pub detail: String,
}

pub const MAX_ATTACHMENTS: usize = 20;
pub const MAX_ATTACHED_MB: u32 = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

pub fn is_subagent(tool: &str) -> bool {
    matches!(tool, "Agent" | "Task" | "task" | "subagent" | "invoke_subagent")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StillWorking;

impl fmt::Display for StillWorking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for StillWorking {}

impl Session {
    pub fn idle(&self) -> Result<(), StillWorking> {
        if self.status.waiting() { Ok(()) } else { Err(StillWorking) }
    }

    pub fn start(&mut self) -> Result<(), StillWorking> {
        self.idle()?;
        (self.status, self.archived) = (SessionStatus::Working, false);
        Ok(())
    }

    pub fn choose(&mut self, engine: Engine) -> Engine {
        self.model = None;
        std::mem::replace(&mut self.engine, engine)
    }

    pub fn finish(&mut self, status: SessionStatus) {
        debug_assert!(status.waiting());
        self.status = status;
        self.subagents.clear();
    }

    pub fn archive(&mut self, archived: bool) -> Result<(), StillWorking> {
        self.idle()?;
        self.archived = archived;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entry {
    Person {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<Attachment>,
    },
    Agent {
        text: String,
    },
    Step {
        id: String,
        tool: String,
        detail: String,
        failed: Option<bool>,
    },
    Problem {
        failure: Failure,
    },
    Note {
        notice: Notice,
    },
}

impl Entry {
    fn len(&self) -> usize {
        ENTRY_OVERHEAD
            + match self {
                Self::Person { text, files } => {
                    let file = |f: &Attachment| f.name.len() + f.path.as_os_str().len();
                    text.len() + files.iter().map(|f| ENTRY_OVERHEAD + file(f)).sum::<usize>()
                }
                Self::Agent { text } => text.len(),
                Self::Problem { failure } => failure.to_string().len(),
                Self::Note { .. } => 0,
                Self::Step { id, tool, detail, .. } => id.len() + tool.len() + detail.len(),
            }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update {
    TurnStarted {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<Attachment>,
        at: u64,
    },
    TurnEnded {
        status: SessionStatus,
        cost_usd: f64,
        at: u64,
    },
    Add {
        entry: Entry,
    },
    Text {
        text: String,
    },
    StepEnded {
        id: String,
        failed: bool,
    },
    StepsStopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub first: u64,
    pub started_at: u64,
    pub ended: Option<TurnEnd>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnEnd {
    pub at: u64,
    pub status: SessionStatus,
    pub cost_usd: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    #[serde(default)]
    pub turns: VecDeque<Turn>,
    pub entries: VecDeque<Entry>,
    pub forgotten: u64,
}

impl Conversation {
    pub fn subagents(&self) -> Vec<Subagent> {
        let start = self.turns.back().map_or(0, |turn| turn.first.saturating_sub(self.forgotten));
        self.entries
            .iter()
            .skip(start as usize)
            .filter_map(|entry| match entry {
                Entry::Step { id, tool, detail, failed: None } if is_subagent(tool) => {
                    Some(Subagent { id: id.clone(), detail: detail.clone() })
                }
                _ => None,
            })
            .take(MAX_SUBAGENTS)
            .collect()
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::TurnStarted { text, files, at } => {
                let first = self.forgotten + self.entries.len() as u64;
                self.turns.push_back(Turn { first, started_at: at, ended: None });
                self.entries.push_back(Entry::Person { text, files });
            }
            Update::TurnEnded { status, cost_usd, at } => {
                if let Some(turn) = self.turns.back_mut().filter(|t| t.ended.is_none()) {
                    turn.ended = Some(TurnEnd { at, status, cost_usd });
                }
                return;
            }
            Update::Add { entry: Entry::Agent { text } } => self.speak(&text, true),
            Update::Add { entry } => self.entries.push_back(entry),
            Update::Text { text } => {
                let speaking = matches!(self.entries.back(), Some(Entry::Agent { .. }));
                if !speaking && text.trim().is_empty() {
                    return;
                }
                self.speak(if speaking { &text } else { text.trim_start() }, !speaking);
            }
            Update::StepEnded { id: ended, failed } => {
                let step = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Step { id, failed, .. } if *id == ended && failed.is_none() => {
                        Some(failed)
                    }
                    _ => None,
                });
                if let Some(step) = step {
                    *step = Some(failed);
                }
                return;
            }
            Update::StepsStopped => {
                for entry in &mut self.entries {
                    if let Entry::Step { failed: failed @ None, .. } = entry {
                        *failed = Some(true);
                    }
                }
                return;
            }
        }
        self.trim();
    }

    fn speak(&mut self, mut text: &str, mut new: bool) {
        loop {
            let used = match self.entries.back() {
                Some(Entry::Agent { text }) if !new => text.len(),
                _ => {
                    self.entries.push_back(Entry::Agent { text: String::new() });
                    0
                }
            };
            let (now, rest) = split_text(text, MAX_ENTRY_BYTES.saturating_sub(used));
            if let Some(Entry::Agent { text }) = self.entries.back_mut() {
                text.push_str(now);
            }
            if rest.is_empty() {
                return;
            }
            (text, new) = (rest, true);
        }
    }

    pub fn refit(&mut self) {
        let long = |e: &Entry| e.len() > ENTRY_OVERHEAD + MAX_ENTRY_BYTES;
        if self.entries.iter().any(long) {
            for entry in std::mem::take(&mut self.entries) {
                self.apply(Update::Add { entry });
            }
        }
    }

    pub fn entries_of(&self, turn: usize) -> Range<usize> {
        let at = |turn: &Turn| turn.first.saturating_sub(self.forgotten) as usize;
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
        range.filter_map(|i| match self.entries.get(i) {
            Some(Entry::Agent { text }) if !text.trim().is_empty() => Some((i, text.as_str())),
            _ => None,
        })
    }

    pub fn reply(&self, first: u64) -> Option<String> {
        let turn = self.turns.iter().find(|t| t.first == first)?;
        let (mut reply, mut last) = (String::new(), None);
        for (i, text) in self.said_in(turn) {
            match last {
                None => {}
                Some((before, len)) if before + 1 == i && len >= MAX_ENTRY_BYTES / 2 => {}
                Some(_) => {
                    reply.truncate(reply.trim_end().len());
                    reply.push_str("\n\n");
                }
            }
            reply.push_str(text);
            last = Some((i, text.len()));
        }
        reply.truncate(reply.trim_end().len());
        (!reply.is_empty()).then_some(reply)
    }

    fn trim(&mut self) {
        let mut bytes: usize = self.entries.iter().map(Entry::len).sum();
        while bytes > MAX_BYTES
            && self.entries.len() > 1
            && let Some(old) = self.entries.pop_front()
        {
            bytes -= old.len();
            self.forgotten += 1;
        }
        while self.turns.get(1).is_some_and(|next| next.first <= self.forgotten) {
            self.turns.pop_front();
        }
    }

    pub fn transcript(&self, max: usize) -> String {
        let (mut parts, mut bytes) = (vec![], 0);
        for entry in self.entries.iter().rev() {
            let part = match entry {
                Entry::Person { text, files } => {
                    let files = files.iter().map(|f| format!("[Adjunto: {}]\n", f.path.display()));
                    format!("Persona: {text}\n{}\n", files.collect::<String>())
                }
                Entry::Agent { text } => format!("Agente: {}\n\n", text.trim_end()),
                Entry::Step { tool, detail, .. } => format!("[{tool}: {detail}]\n"),
                Entry::Note { notice: Notice::Merged { base, .. } } => {
                    format!("[Cambios fusionados en {base}.]\n")
                }
                Entry::Note { notice: Notice::PullRequest { url } } => {
                    format!("[Pull request abierto: {url}]\n")
                }
                Entry::Note { notice: Notice::TurnStopped } => "[Has parado aquí.]\n".into(),
                Entry::Note { notice: Notice::AgentReplaced } => {
                    "[No se ha podido recuperar la conversación del agente: sigue otro, que ha recibido lo hablado.]\n".into()
                }
                Entry::Note { notice: Notice::Text { text } } => format!("[{text}]\n"),
                Entry::Note { .. } | Entry::Problem { .. } => continue,
            };
            bytes += part.len();
            if bytes > max {
                break;
            }
            parts.push(part);
        }
        parts.reverse();
        parts.concat()
    }
}

pub fn split_text(text: &str, max: usize) -> (&str, &str) {
    if text.len() <= max {
        return (text, "");
    }
    let end = text.floor_char_boundary(max);
    let line = text[..end].rfind('\n').map(|at| at + 1).filter(|at| *at > end / 2);
    text.split_at(line.unwrap_or(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Update {
        Update::Text { text: text.into() }
    }

    fn step(id: &str) -> Update {
        let (tool, detail) = ("Bash".into(), "ls".into());
        Update::Add { entry: Entry::Step { id: id.into(), tool, detail, failed: None } }
    }

    #[test]
    fn a_session_waits_for_a_reason_and_can_be_archived() {
        use SessionStatus::*;
        let mut s = Session {
            id: SessionId(1),
            title: "x".into(),
            worktree: WorktreeId(1),
            engine: Engine::default(),
            status: Done,
            archived: false,
            model: None,
            cost_usd: 0.,
            created_at: 0,
            subagents: vec![Subagent { id: "a".into(), detail: "mira".into() }],
        };
        s.start().unwrap();
        assert_eq!((s.start(), s.archive(true)), (Err(StillWorking), Err(StillWorking)));
        for (error, status) in [
            (None, Done),
            (Some(Failure::other("se ha caído")), Failed),
            (Some(Failure::other("You've hit your limit · resets 3pm")), Limit),
        ] {
            assert_eq!(SessionStatus::after(error.as_ref()), status);
        }
        s.finish(Limit);
        assert_eq!(s.subagents, []);
        s.archive(true).unwrap();
        s.start().unwrap();
        assert!(!s.archived, "escribir la retoma");
    }

    #[test]
    fn text_continues_until_something_else_happens() {
        let mut c = Conversation::default();
        for update in
            [text("\n\n"), text("\n\nho"), text("la"), step("a"), text("\n\n"), text("ya")]
        {
            c.apply(update);
        }
        c.apply(step("b"));
        c.apply(Update::StepEnded { id: "a".into(), failed: false });
        c.apply(Update::StepsStopped);
        let agent = |text: &str| Entry::Agent { text: text.into() };
        assert_eq!((&c.entries[0], &c.entries[2]), (&agent("hola"), &agent("ya")));
        let failed = |i: usize| match c.entries[i] {
            Entry::Step { failed, .. } => failed,
            _ => panic!(),
        };
        assert_eq!((failed(1), failed(3)), (Some(false), Some(true)));
        assert_eq!(c.transcript(1000), "Agente: hola\n\n[Bash: ls]\nAgente: ya\n\n[Bash: ls]\n");
        assert_eq!(c.transcript(20), "[Bash: ls]\n");
    }

    #[test]
    fn only_the_subagents_at_work_in_this_turn_are_listed() {
        let mut c = Conversation::default();
        let start = |text: &str| Update::TurnStarted { text: text.into(), files: vec![], at: 0 };
        let agent = |id: &str, tool: &str| {
            let (id, tool, detail) = (id.into(), tool.into(), format!("mira {id}"));
            Update::Add { entry: Entry::Step { id, tool, detail, failed: None } }
        };
        c.apply(start("uno"));
        c.apply(agent("viejo", "Agent"));
        c.apply(start("dos"));
        for update in [agent("a", "Agent"), step("b"), agent("c", "invoke_subagent")] {
            c.apply(update);
        }
        let listed =
            |c: &Conversation| -> Vec<_> { c.subagents().into_iter().map(|s| s.detail).collect() };
        assert_eq!(listed(&c), ["mira a", "mira c"]);
        c.apply(Update::StepEnded { id: "a".into(), failed: false });
        assert_eq!(listed(&c), ["mira c"]);
        c.apply(Update::StepsStopped);
        assert_eq!(c.subagents(), []);
    }

    #[test]
    fn turns_know_what_was_said_in_them_and_what_they_cost() {
        let mut c = Conversation::default();
        c.apply(text("de antes"));
        for (n, at) in [("uno", 10), ("dos", 20)] {
            c.apply(Update::TurnStarted { text: n.into(), files: vec![], at });
            c.apply(text("vale"));
            let status = SessionStatus::Done;
            c.apply(Update::TurnEnded { status, cost_usd: 0.5, at: at + 5 });
        }
        c.apply(Update::TurnEnded { status: SessionStatus::Failed, cost_usd: 9., at: 99 });
        assert_eq!((c.entries_of(0), c.entries_of(1)), (1..3, 3..5));
        let ended = c.turn_ending_at(2).unwrap().ended.unwrap();
        assert_eq!((ended.at, ended.cost_usd), (15, 0.5));
        assert!(c.turn_ending_at(1).is_none() && c.turn_ending_at(0).is_none());
        assert_eq!(c.turns[1].ended.unwrap().status, SessionStatus::Done);

        c.apply(text(&"ñ línea\n".repeat(200_000)));
        assert_eq!((c.turns.len(), c.entries_of(0)), (1, 0..c.entries.len()));
    }

    #[test]
    fn a_reply_is_everything_the_agent_said_in_its_turn() {
        let mut c = Conversation::default();
        let start = |text: &str| Update::TurnStarted { text: text.into(), files: vec![], at: 0 };
        c.apply(start("uno"));
        for update in [text("**Miro**\n"), step("a"), text("- hecho\n"), step("b")] {
            c.apply(update);
        }
        c.apply(Update::Add { entry: Entry::Agent { text: "Fin.\n".into() } });
        c.apply(Update::Add { entry: Entry::Agent { text: "Otro.".into() } });
        c.apply(start("dos"));
        c.apply(step("c"));
        c.apply(start("tres"));
        let long = "ñ línea\n".repeat(MAX_ENTRY_BYTES / 5);
        c.apply(text(&long));
        let reply = |turn: usize| c.reply(c.turns[turn].first);
        assert_eq!(reply(0).unwrap(), "**Miro**\n\n- hecho\n\nFin.\n\nOtro.");
        assert_eq!(reply(1), None);
        assert!(c.said_in(&c.turns[2]).count() > 1);
        assert_eq!(reply(2).unwrap(), long.trim_end());
        assert_eq!(c.reply(99), None);
    }

    #[test]
    fn a_huge_text_is_split_and_the_end_is_kept() {
        let huge = format!("{}fin", "ñ línea\n".repeat(200_000));
        let mut c = Conversation::default();
        c.apply(step("a"));
        c.apply(text(&huge));
        let said = |c: &Conversation| {
            let all = c.entries.iter().filter_map(|e| match e {
                Entry::Agent { text } if text.len() <= MAX_ENTRY_BYTES => Some(text.as_str()),
                _ => None,
            });
            all.collect::<String>()
        };
        assert!(c.forgotten > 0 && said(&c).len() > MAX_BYTES * 3 / 4);
        assert!(huge.ends_with(&said(&c)));

        let mut old = Conversation::default();
        old.entries.push_back(Entry::Agent { text: huge.clone() });
        old.refit();
        assert!(old.entries.len() > 2 && huge.ends_with(&said(&old)));
    }

    #[test]
    fn the_worst_conversation_fits_in_a_message() {
        let mut c = Conversation::default();
        for _ in 0..200 {
            c.apply(text(&"\u{1}".repeat(10_000)));
            c.apply(step("x"));
        }
        assert!(c.forgotten > 0 && c.entries.len() > 10);
        assert!(serde_json::to_string(&c).unwrap().len() < crate::protocol::MAX_LINE_BYTES);
    }
}
