use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Value, json};
use stardust_core::{
    Engine, Pause, PermissionMode, Problem, Queue, SessionId, Spent, StillWorking, WorktreeId,
    run::{
        Abilities, Applied, Attempt, Content, Id, Outcome, Parent, Report, Run, RunId, Status,
        StepInfo, StepKind, Transcript, UNNAMED, Write,
    },
};

use crate::text::visible_line;

const ONLY: u32 = 1;
pub const MAX_NAME_CHARS: usize = 200;
const MAX_NAMES: usize = 1000;

pub struct SessionRecord {
    pub id: SessionId,
    pub run: Run,
    pub resume: Option<String>,
    pub accepted: Option<Engine>,
    pub queue: Queue,
    pub mode_override: Option<PermissionMode>,
}

#[derive(Deserialize)]
struct Head {
    run: Value,
    resume: Option<String>,
    accepted: Option<Engine>,
    #[serde(default)]
    queue: Queue,
    #[serde(default)]
    mode_override: Option<PermissionMode>,
}

#[derive(Deserialize)]
struct Chat {
    step: Value,
    transcript: Transcript,
}

impl SessionRecord {
    pub fn new(
        id: SessionId,
        title: String,
        worktree: WorktreeId,
        engine: Engine,
        now: u64,
    ) -> Self {
        let can = Abilities { say: true, interrupt: true, decide: true, ..Abilities::default() };
        let title = if title.is_empty() { id.to_string() } else { title };
        let run = Run::new(id.into(), None, title, can, now).expect("el título es una línea corta");
        let mut record = Self {
            id,
            run,
            resume: None,
            accepted: None,
            queue: Queue::default(),
            mode_override: None,
        };
        let step = StepInfo {
            id: Id::chat(),
            parent: None,
            name: engine.backend.label().into(),
            kind: StepKind::Agent,
            engine: Some(engine),
            worktree: Some(worktree),
        };
        record.apply(Report::Step { step });
        record.apply(Report::Queued { step: Id::chat(), attempt: ONLY });
        record
    }

    pub fn read(head: &[u8], chat: &[u8]) -> Option<(Self, Transcript)> {
        let Head { mut run, resume, accepted, queue, mode_override } =
            serde_json::from_slice(head).ok()?;
        let Chat { step, transcript } = serde_json::from_slice(chat).ok()?;
        run["steps"] = json!([step]);
        run["own_mode"] = json!(mode_override.is_some());
        let record = Self::of(serde_json::from_value(run).ok()?, resume, accepted)?;
        Some((Self { queue, mode_override, ..record }, transcript))
    }

    pub fn of(mut run: Run, resume: Option<String>, accepted: Option<Engine>) -> Option<Self> {
        let RunId::Session(id) = run.id() else { return None };
        let chat = run.step(&Id::chat())?;
        chat.current().filter(|attempt| attempt.number == ONLY)?;
        if chat.info.worktree.is_none() || chat.info.engine.is_none() {
            return None;
        }
        if !run.can().decide {
            let can = Abilities { decide: true, ..run.can() };
            let _ = run.apply(Report::Connected { can });
        }
        Some(Self { id, run, resume, accepted, queue: Queue::default(), mode_override: None })
    }

    pub fn load(&mut self, transcript: Transcript) {
        self.run.load(&Id::chat(), ONLY, transcript).expect("se comprueba al leerla");
    }

    pub fn rows(&self) -> serde_json::Result<(Value, Value)> {
        let Self { run, resume, accepted, queue, mode_override, .. } = self;
        let mut run = serde_json::to_value(run)?;
        run["steps"] = json!([]);
        let chat = json!({
            "step": self.run.step(&Id::chat()), "transcript": self.transcript().head(),
        });
        let head = json!({
            "run": run,
            "resume": resume,
            "accepted": accepted,
            "queue": queue,
            "mode_override": mode_override,
        });
        Ok((head, chat))
    }

    pub fn info(&self) -> &StepInfo {
        &self.run.step(&Id::chat()).expect("toda sesión tiene su paso").info
    }

    pub fn now(&self) -> &Attempt {
        let step = self.run.step(&Id::chat()).and_then(|step| step.current());
        step.expect("toda sesión tiene su intento")
    }

    pub fn transcript(&self) -> &Transcript {
        self.now().transcript().expect("siempre está cargada")
    }

    pub fn worktree(&self) -> WorktreeId {
        self.info().worktree.expect("se comprueba al leerla")
    }

    pub fn engine(&self) -> &Engine {
        self.info().engine.as_ref().expect("se comprueba al leerla")
    }

    pub fn idle(&self) -> Result<(), StillWorking> {
        if matches!(self.now().status(), Status::Working | Status::Waiting) {
            Err(StillWorking)
        } else {
            Ok(())
        }
    }

    pub fn set_mode(&mut self, mode: PermissionMode) -> bool {
        let own = self.mode_override.is_some();
        self.apply(Report::Mode { mode, own }).outline
    }

    pub fn apply(&mut self, report: Report) -> Applied {
        self.run.apply(report).unwrap_or_else(|e| {
            eprintln!("stardustd: {}: {e}", self.id);
            Applied::default()
        })
    }

    pub fn write(&mut self, write: Write) -> Applied {
        self.apply(Report::Write { step: Id::chat(), attempt: ONLY, write })
    }

    pub fn start(&mut self, at: u64) {
        self.apply(Report::Archived { archived: false });
        self.apply(Report::Started { step: Id::chat(), attempt: ONLY, at });
    }

    pub fn archive(&mut self, archived: bool) {
        self.apply(Report::Archived { archived });
    }

    pub fn choose(&mut self, engine: Engine) {
        let step = StepInfo { engine: Some(engine), ..self.info().clone() };
        self.apply(Report::Step { step });
    }

    pub fn runs_on(&mut self, model: String) -> bool {
        self.progress(Some(model), Spent::default())
    }

    pub fn spend(&mut self, more: Spent) {
        let now = self.now();
        let mut spent = Spent { tokens: now.tokens, cost_usd: now.cost_usd };
        spent += more;
        self.progress(None, spent);
    }

    fn progress(&mut self, model: Option<String>, spent: Spent) -> bool {
        let Spent { tokens, cost_usd } = spent;
        let step = Id::chat();
        let report =
            Report::Progress { step, attempt: ONLY, model, tokens, cost_usd, log_lines: None };
        self.apply(report).outline
    }

    pub fn recover(&mut self, now: u64) -> bool {
        let paused = self.queue.pause(Pause::Closed);
        if self.idle().is_ok() {
            return paused;
        }
        let failure = Problem::StardustClosed.into();
        if !self.transcript().is_working() {
            self.write(self.transcript().starting(now));
        }
        let mut writes = self.transcript().stopping(now);
        writes.push(self.transcript().adding(Content::Problem { failure }));
        writes.extend(self.transcript().finishing(Outcome::Failed, None, now));
        writes.into_iter().for_each(|write| drop(self.write(write)));
        true
    }

    pub fn follow_subagents(&mut self, now: u64) -> bool {
        let working = self.transcript().subagents();
        let working: Vec<_> = working
            .map(|(id, call)| {
                let name = visible_line(&call.detail);
                let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
                let name = if name.is_empty() { UNNAMED.into() } else { name };
                (id.clone(), name, call.started_at.unwrap_or(now))
            })
            .collect();
        let known = self.run.steps().iter().filter(|s| s.info.parent.is_some());
        let known: Vec<_> = known.map(|s| s.info.id.clone()).collect();
        let gone: Vec<_> =
            known.iter().filter(|id| working.iter().all(|(w, ..)| w != *id)).collect();
        gone.iter().for_each(|id| self.run.forget(id));
        let mut changed = !gone.is_empty();
        for (id, name, at) in working.into_iter().filter(|(id, ..)| !known.contains(id)) {
            let step = StepInfo {
                id: id.clone(),
                parent: Some(Parent { step: Id::chat(), attempt: ONLY }),
                name,
                kind: StepKind::Agent,
                engine: None,
                worktree: None,
            };
            changed |= self.apply(Report::Step { step }).outline;
            self.apply(Report::Started { step: id, attempt: ONLY, at });
        }
        changed
    }
}

#[derive(Default)]
pub struct Names(HashMap<String, Id>);

impl Names {
    pub fn keep(&mut self, name: &str, write: &Write) {
        let Write::Entry { id, .. } = write else { return };
        if id.as_str() == name {
            self.0.remove(name);
            return;
        }
        if self.0.len() >= MAX_NAMES {
            self.0.clear();
        }
        self.0.insert(name.into(), id.clone());
    }

    pub fn find(&self, name: &str) -> Option<Id> {
        self.0.get(name).cloned().or_else(|| name.try_into().ok())
    }
}
