use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use stardust_core::{
    Attachment, Engine, Failure, JobId, Notice, SessionId, Spent, ToolStep, WorktreeId,
    run::{Content, MAX_ENTRY_BYTES, Outcome, RunId, Transcript, Turn, TurnEnd, Write},
    split_text,
};

use super::rows;
use crate::{
    chat::{MAX_NAME_CHARS, SessionRecord},
    text::visible_line,
};

#[derive(Deserialize)]
struct Record {
    session: Session,
    conversation: Talk,
    #[serde(default)]
    resume: Option<String>,
    #[serde(default)]
    accepted: Option<Engine>,
}

#[derive(Deserialize)]
struct Session {
    id: SessionId,
    title: String,
    worktree: WorktreeId,
    engine: Engine,
    status: Status,
    #[serde(default)]
    archived: bool,
    model: Option<String>,
    #[serde(flatten)]
    spent: Spent,
    created_at: u64,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Working,
    Done,
    Stopped,
    Failed,
    Limit,
}

#[derive(Deserialize)]
struct Talk {
    #[serde(default)]
    turns: Vec<OldTurn>,
    entries: Vec<Entry>,
    forgotten: u64,
}

#[derive(Deserialize)]
struct OldTurn {
    first: u64,
    started_at: u64,
    ended: Option<OldEnd>,
}

#[derive(Deserialize)]
struct OldEnd {
    at: u64,
    status: Status,
    cost_usd: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Entry {
    Person {
        text: String,
        #[serde(default)]
        files: Vec<Attachment>,
    },
    Agent {
        text: String,
    },
    Step(ToolStep),
    Problem {
        failure: Failure,
    },
    Note {
        notice: Notice,
    },
}

impl Status {
    fn outcome(self) -> Outcome {
        match self {
            Self::Done => Outcome::Done,
            Self::Stopped => Outcome::Stopped,
            Self::Limit => Outcome::Limit,
            Self::Working | Self::Failed => Outcome::Failed,
        }
    }
}

impl Record {
    fn update(self) -> Option<SessionRecord> {
        let Session { id, title, worktree, mut engine, status, .. } = self.session;
        let title: String = visible_line(&title).trim().chars().take(MAX_NAME_CHARS).collect();
        if !engine.valid() {
            engine.model = None;
        }
        let at = self.session.created_at;
        let mut old = SessionRecord::new(id, title, worktree, engine, at);
        let transcript = self.conversation.update();
        old.start(transcript.turns.front().map_or(at, |turn| turn.started_at));
        old.archive(self.session.archived);
        if let Some(model) = self.session.model {
            old.runs_on(model);
        }
        old.spend(self.session.spent);
        let end = |outcome| TurnEnd { at, outcome, cost_usd: None };
        let turn = match (status, transcript.turns.back()) {
            (Status::Working, last) => last.copied().filter(|turn| turn.ended.is_none()),
            (_, Some(last)) => {
                Some(Turn { ended: last.ended.or(Some(end(status.outcome()))), ..*last })
            }
            (_, None) => {
                let ended = Some(end(status.outcome()));
                Some(Turn { number: 0, first: 0, started_at: at, ended })
            }
        };
        let mut run = json!(old.run);
        *run.pointer_mut("/steps/0/attempts/0/turn")? = json!(turn);
        let (resume, accepted) = (self.resume, self.accepted);
        let saved = json!({
            "run": run, "transcript": transcript, "resume": resume, "accepted": accepted,
        });
        super::tables::read_session(saved.to_string().as_bytes())
    }
}

impl Talk {
    fn update(self) -> Transcript {
        let mut new = Transcript { first: self.forgotten, ..Transcript::default() };
        let mut turns = self.turns.into_iter().zip(1..).peekable();
        let mut open = |new: &mut Transcript, until: u64| {
            while let Some((old, number)) = turns.next_if(|(turn, _)| turn.first <= until) {
                let first = if old.first < self.forgotten { old.first } else { new.next() };
                let ended = old.ended.map(|end| {
                    let OldEnd { at, status, cost_usd } = end;
                    TurnEnd { at, outcome: status.outcome(), cost_usd }
                });
                let turn = Turn { number, first, started_at: old.started_at, ended };
                new.turns.push_back(turn);
            }
        };
        for (entry, at) in self.entries.into_iter().zip(self.forgotten..) {
            open(&mut new, at);
            entry.move_to(&mut new);
        }
        open(&mut new, u64::MAX);
        new
    }
}

impl Entry {
    fn move_to(self, new: &mut Transcript) {
        let write = match self {
            Self::Agent { text } => {
                let mut rest = &text[..];
                while !rest.is_empty() {
                    let (now, left) = split_text(rest, MAX_ENTRY_BYTES);
                    let write = new.adding(Content::Agent { text: now.into() });
                    put(new, write);
                    rest = left;
                }
                return;
            }
            Self::Step(ToolStep { id, call, .. }) => new.calling(&id, call),
            Self::Person { text, files } => {
                let text = split_text(&text, MAX_ENTRY_BYTES / 2).0.into();
                new.adding(Content::Person { text, files })
            }
            Self::Problem { failure } => new.adding(Content::Problem { failure }),
            Self::Note { notice } => new.adding(Content::Note { notice }),
        };
        put(new, write);
    }
}

fn put(new: &mut Transcript, write: Write) {
    if let Err(e) = new.write(write) {
        eprintln!("stardustd: no se ha podido conservar una entrada: {e}");
    }
}

pub fn sessions(db: &Connection) -> Result<()> {
    for (id, data) in rows(db, "SELECT id, data FROM sessions")? {
        let record = serde_json::from_slice::<Record>(&data).ok().and_then(Record::update);
        let Some(record) = record else { continue };
        db.execute(
            "UPDATE sessions SET data = ? WHERE id = ?",
            params![super::tables::session_json(&record)?, id],
        )?;
    }
    for (row, data) in rows(db, "SELECT rowid, data FROM subagents")? {
        let Ok(talk) = serde_json::from_slice::<Talk>(&data) else { continue };
        let talk = serde_json::to_string(&talk.update())?;
        db.execute("UPDATE subagents SET data = ? WHERE rowid = ?", params![talk, row])?;
    }
    Ok(())
}

pub fn events(db: &Connection) -> Result<()> {
    for (seq, data) in rows(db, "SELECT seq, data FROM events")? {
        let Ok(mut event) = serde_json::from_slice::<Value>(&data) else { continue };
        let Some(about) = event.get_mut("about") else { continue };
        let number = |key: &str| about.get(key)?.as_u64().and_then(|id| u32::try_from(id).ok());
        let run: RunId = match (number("session"), number("job")) {
            (Some(session), _) => SessionId(session).into(),
            (_, Some(job)) => JobId(job).into(),
            _ => continue,
        };
        let step = about.get("node").cloned().unwrap_or_default();
        *about = json!({ "type": "run", "run": run, "step": step });
        let mut update = db.prepare_cached("UPDATE events SET data = ? WHERE seq = ?")?;
        update.execute(params![event.to_string(), seq]).context("no se pudo actualizar")?;
    }
    Ok(())
}
