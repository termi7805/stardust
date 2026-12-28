use stardust_core::{
    Attachment, Engine, SessionId, ToolCall, WorktreeId,
    run::{
        Change, Content, Entry, Id, MAX_TRANSCRIPT_BYTES, Outcome, Run, RunId, Status, Transcript,
        UNNAMED, Write,
    },
};

use crate::{
    review::Author,
    text::{LINE_CHARS, NAME_CHARS, clean, reveal},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    pub worktree: WorktreeId,
    pub engine: Engine,
    pub status: SessionStatus,
    pub archived: bool,
    pub model: Option<String>,
    pub created_at: u64,
    pub subagents: Vec<Subagent>,
    pub turn: Turn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub number: u32,
    pub started_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subagent {
    pub id: Id,
    pub detail: String,
}

impl Session {
    pub fn author(&self) -> Author {
        Author::of_engine(&self.engine, self.model.as_deref())
    }

    pub fn read(run: &Run) -> Option<Self> {
        let RunId::Session(id) = run.id() else { return None };
        let chat = run.step(&Id::chat())?;
        let inside = run.steps().iter().filter(|step| step.info.parent.is_some());
        let subagents = inside.map(|step| {
            let name = &step.info.name;
            let detail = if name == UNNAMED { String::new() } else { clean(name, LINE_CHARS) };
            Subagent { id: step.info.id.clone(), detail }
        });
        let status = match run.status() {
            Status::Working | Status::Waiting => SessionStatus::Working,
            Status::Ended(Outcome::Done) => SessionStatus::Done,
            Status::Ended(Outcome::Stopped) => SessionStatus::Stopped,
            Status::Ended(Outcome::Limit) => SessionStatus::Limit,
            Status::Ended(Outcome::Failed | Outcome::Skipped) | Status::Pending => {
                SessionStatus::Failed
            }
        };
        let model = chat.current().and_then(|now| now.model.as_deref());
        let turn = chat
            .current()
            .and_then(|now| now.turn.as_ref())
            .map(|turn| Turn { number: turn.number, started_at: turn.started_at });
        Some(Self {
            id,
            title: clean(run.title(), NAME_CHARS),
            worktree: chat.info.worktree?,
            engine: chat.info.engine.clone()?,
            status,
            archived: run.archived(),
            model: model.map(|model| clean(model, LINE_CHARS)),
            created_at: run.created_at(),
            subagents: subagents.collect(),
            turn: turn.unwrap_or_default(),
        })
    }

    pub fn choose(&mut self, engine: Engine) {
        (self.model, self.engine) = (None, engine);
    }
}

#[cfg(test)]
impl Session {
    pub fn run(&self) -> Run {
        use stardust_core::run::{Abilities, Parent, Report, StepInfo, StepKind};
        let mut run = Run::new(
            self.id.into(),
            None,
            self.title.clone(),
            Abilities::default(),
            self.created_at,
        )
        .unwrap();
        let info = StepInfo {
            id: Id::chat(),
            parent: None,
            name: "x".into(),
            kind: StepKind::Agent,
            engine: Some(self.engine.clone()),
            worktree: Some(self.worktree),
        };
        let start = |step| Report::Started { step, attempt: 1, at: 0 };
        let mut all = vec![Report::Step { step: info.clone() }, start(Id::chat())];
        for Subagent { id, detail } in &self.subagents {
            let parent = Some(Parent { step: Id::chat(), attempt: 1 });
            let (id, name) = (id.clone(), detail.clone());
            let step = StepInfo {
                id: id.clone(),
                parent,
                name,
                engine: None,
                worktree: None,
                ..info.clone()
            };
            all.extend([Report::Step { step }, start(id)]);
        }
        let outcome = match self.status {
            SessionStatus::Working => None,
            SessionStatus::Done => Some(Outcome::Done),
            SessionStatus::Stopped => Some(Outcome::Stopped),
            SessionStatus::Failed => Some(Outcome::Failed),
            SessionStatus::Limit => Some(Outcome::Limit),
        };
        let Turn { number: last, started_at: at } = self.turn;
        let ended = |turn, outcome| Write::TurnEnded { turn, at, outcome, cost_usd: None };
        let past = (1..last)
            .flat_map(|turn| [Write::TurnStarted { turn, at }, ended(turn, Outcome::Done)]);
        let now = [Write::TurnStarted { turn: last, at }].into_iter();
        for write in past.chain(now).chain(outcome.map(|outcome| ended(last, outcome))) {
            all.push(Report::Write { step: Id::chat(), attempt: 1, write });
        }
        all.push(Report::Archived { archived: self.archived });
        for report in all {
            run.apply(report).unwrap();
        }
        run
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Talk {
    said: Transcript,
    last: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

impl From<Transcript> for Talk {
    fn from(mut said: Transcript) -> Self {
        let last = said.entries.back().map_or(0, |entry| spoken(&entry.content));
        said.entries.iter_mut().for_each(|entry| clean_content(&mut entry.content));
        Self { said, last }
    }
}

impl Talk {
    pub fn said(&self) -> &Transcript {
        &self.said
    }

    pub fn earlier(&self, from: Option<u64>) -> Option<(u64, &str)> {
        self.person().rev().find(|(at, _)| from.is_none_or(|from| *at < from))
    }

    pub fn later(&self, from: u64) -> Option<(u64, &str)> {
        self.person().find(|(at, _)| *at > from)
    }

    fn person(&self) -> impl DoubleEndedIterator<Item = (u64, &str)> {
        let first = self.said.first;
        self.said.entries.iter().enumerate().filter_map(move |(ix, entry)| match &entry.content {
            Content::Person { text, .. } if !text.trim().is_empty() => {
                Some((first + ix as u64, text.as_str()))
            }
            _ => None,
        })
    }

    pub fn write(&mut self, write: Write) -> Result<(), Lost> {
        let Write::Entry { position, id, change } = write else {
            return self.said.write(write).map(drop).map_err(|_| Lost);
        };
        let next = self.said.next();
        if position < self.said.first {
            return Ok(());
        }
        let known = self.said.entries.get_mut((position - self.said.first) as usize);
        match (change, known) {
            (Change::Add { mut content }, None) if position == next => {
                self.last = spoken(&content);
                clean_content(&mut content);
                self.said.entries.push_back(Entry { id, content });
                self.said.trim_to(MAX_TRANSCRIPT_BYTES);
            }
            (Change::Add { .. }, Some(entry)) if entry.id == id => {}
            (Change::Text { offset, text }, Some(entry)) if entry.id == id => {
                if let Content::Tool(call) = &mut entry.content {
                    call.ask(offset, &text);
                    return Ok(());
                }
                let Content::Agent { text: said } = &mut entry.content else { return Err(Lost) };
                if position + 1 < next {
                    return Ok(());
                }
                let known = self.last.checked_sub(offset).ok_or(Lost)? as usize;
                if known < text.len() {
                    said.push_str(&reveal(text.get(known..).ok_or(Lost)?));
                    self.last = offset + text.len() as u64;
                    self.said.trim_to(MAX_TRANSCRIPT_BYTES);
                }
            }
            (Change::ToolEnded { end }, Some(entry)) if entry.id == id => {
                let Content::Tool(call) = &mut entry.content else { return Err(Lost) };
                call.end(end);
            }
            _ => return Err(Lost),
        }
        Ok(())
    }
}

fn spoken(content: &Content) -> u64 {
    if let Content::Agent { text } = content { text.len() as u64 } else { 0 }
}

pub fn clean_call(call: &mut ToolCall) {
    call.tool = clean(&call.tool, NAME_CHARS);
    call.detail = clean(&call.detail, LINE_CHARS);
}

fn clean_files(files: &mut [Attachment]) {
    files.iter_mut().for_each(|file| file.name = clean(&file.name, LINE_CHARS));
}

fn clean_content(content: &mut Content) {
    match content {
        Content::Person { text, files } => {
            *text = reveal(text);
            clean_files(files);
        }
        Content::Agent { text } => *text = reveal(text),
        Content::Tool(call) => clean_call(call),
        Content::Problem { .. } | Content::Note { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{ToolEnd, ToolKind};

    use super::*;

    fn written(raw: &mut Transcript, writes: Vec<Write>) -> Vec<Write> {
        for write in &writes {
            raw.write(write.clone()).unwrap();
        }
        writes
    }

    #[test]
    fn what_is_shown_is_clean_and_follows_the_original() {
        let mut raw = Transcript::default();
        let start = vec![raw.starting(1)];
        let mut all = written(&mut raw, start);
        let mut talk = Talk::from(raw.clone());
        for text in ["a\tb", "\u{202e}c", "d\t"] {
            let writes = raw.saying(text);
            all.extend(written(&mut raw, writes));
        }
        let tool = ToolCall { kind: ToolKind::Run, tool: "Bash".into(), ..ToolCall::default() };
        let writes = vec![raw.calling("t", tool)];
        all.extend(written(&mut raw, writes));
        let writes = raw.saying("fin");
        all.extend(written(&mut raw, writes));
        let end = ToolEnd::new(Some(2), false);
        let writes = vec![raw.ending(&"t".try_into().unwrap(), end).unwrap()];
        all.extend(written(&mut raw, writes));
        for write in all.iter().chain(&all) {
            talk.write(write.clone()).unwrap();
        }
        let text = Content::Agent { text: "a    b‹U+202E›cd    ".into() };
        assert_eq!((talk.said().entries.len(), &talk.said().entries[0].content), (3, &text));
        assert_eq!(talk, Talk::from(raw.clone()));

        let writes = raw.saying(" más");
        written(&mut raw, writes);
        let lost = raw.saying("!");
        assert_eq!(talk.write(lost[0].clone()), Err(Lost));
        let gap = Write::Entry {
            position: 9,
            id: 9.into(),
            change: Change::Add { content: Content::Agent { text: "x".into() } },
        };
        assert_eq!(talk.write(gap), Err(Lost));
    }

    #[test]
    fn the_messages_of_the_person_are_walked_one_by_one() {
        let person = |text: &str| Content::Person { text: text.into(), files: vec![] };
        let agent = Content::Agent { text: "hecho".into() };
        let all = [person("uno"), agent.clone(), person(" "), person("dos"), agent];
        let entries = all.into_iter().map(|content| Entry { id: 1.into(), content }).collect();
        let talk = Talk::from(Transcript { first: 10, entries, ..Transcript::default() });
        assert_eq!(talk.earlier(None), Some((13, "dos")));
        assert_eq!(talk.earlier(Some(13)), Some((10, "uno")));
        assert_eq!(talk.earlier(Some(10)), None);
        assert_eq!((talk.later(10), talk.later(13)), (Some((13, "dos")), None));
        assert_eq!(Talk::default().earlier(None), None);
    }

    #[test]
    fn a_long_talk_forgets_its_beginning() {
        let mut raw = Transcript::default();
        let mut talk = Talk::default();
        for _ in 0..30 {
            let writes = raw.saying(&"línea\t\n".repeat(8_000));
            for write in written(&mut raw, writes) {
                talk.write(write).unwrap();
            }
        }
        assert!(talk.said().first >= raw.first && raw.first > 0);
        assert_eq!(talk.said().next(), raw.next());
    }
}
