use stardust_core::{
    SessionId,
    run::{Outcome, RunId, Transcript},
};
use stardust_runtime::session::{self, SessionEvent};

use super::{sessions::batches, *};
use crate::chat::Names;

const MAX_BYTES: usize = 128 * 1024;
const MAX_OPEN: usize = 100;
const MAX_FOLLOWED: usize = 32;

#[derive(Default)]
pub struct Subagents(BTreeMap<String, Open>);

struct Open {
    transcript: Transcript,
    names: Names,
    unsaved: bool,
}

pub struct Watcher {
    outbox: Outbox,
    run: RunId,
    step: Id,
}

impl Watcher {
    pub fn run(&self) -> RunId {
        self.run
    }
}

impl Subagents {
    pub fn unsaved(&self) -> impl Iterator<Item = (&str, &Transcript)> {
        let unsaved = self.0.iter().filter(|(_, open)| open.unsaved);
        unsaved.map(|(id, open)| (&id[..], &open.transcript))
    }

    pub fn saved(&mut self) {
        self.0.retain(|_, open| open.transcript.is_working());
        self.0.values_mut().for_each(|open| open.unsaved = false);
    }
}

pub fn call(tool: String, detail: String) -> ToolCall {
    ToolCall {
        kind: tool_kind(&tool),
        tool,
        detail,
        started_at: Some(now_ms()),
        ..ToolCall::default()
    }
}

impl<B: Backend> Engine<B> {
    pub(super) fn heard_inside(&mut self, id: SessionId, subagent: &Id, event: SessionEvent) {
        if !matches!(
            event,
            SessionEvent::Text(_)
                | SessionEvent::Asked(_)
                | SessionEvent::Step { .. }
                | SessionEvent::StepEnded { .. }
        ) {
            return;
        }
        let Some(open) = self.open_subagent(id, subagent) else { return };
        if open.transcript.turns.is_empty() {
            self.told_inside(id, subagent, |talk| vec![talk.starting(now_ms())]);
        }
        match event {
            SessionEvent::Text(text) => {
                self.told_inside(id, subagent, |talk| talk.saying(&text));
            }
            SessionEvent::Asked(text) => {
                let text = clip(&text, MAX_PROMPT_BYTES);
                let asked = Content::Person { text, files: vec![] };
                self.told_inside(id, subagent, |talk| vec![talk.adding(asked)]);
            }
            SessionEvent::Step { id: step, tool, detail } => {
                let Some(open) = self.open_subagent(id, subagent) else { return };
                let write = open.transcript.calling(&step, call(tool, detail));
                open.names.keep(&step, &write);
                self.told_inside(id, subagent, |_| vec![write]);
            }
            SessionEvent::StepEnded { id: step, failed } => {
                let open = self.open_subagent(id, subagent);
                let Some(step) = open.and_then(|open| open.names.find(&step)) else { return };
                let end = ToolEnd::new(Some(now_ms()), failed);
                let ended = |talk: &Transcript| talk.ending(&step, end).into_iter().collect();
                self.told_inside(id, subagent, ended);
                self.subagent_ended(id, &step, failed);
            }
            _ => {}
        }
    }

    pub(super) fn subagent_ended(&mut self, id: SessionId, subagent: &Id, failed: bool) {
        self.close_subagent(id, subagent, if failed { Outcome::Failed } else { Outcome::Done });
    }

    pub(super) fn close_subagents(&mut self, id: SessionId, outcome: Outcome) {
        let Some(open) = self.sessions.subagents(id) else { return };
        let open: Vec<_> = open.0.keys().filter_map(|id| Id::try_from(&id[..]).ok()).collect();
        for subagent in open {
            self.close_subagent(id, &subagent, outcome);
        }
    }

    fn close_subagent(&mut self, id: SessionId, subagent: &Id, outcome: Outcome) {
        let open = self.sessions.subagents(id).and_then(|all| all.0.get(subagent.as_str()));
        if open.is_some_and(|open| open.transcript.is_working()) {
            let finish = |talk: &Transcript| talk.finishing(outcome, None, now_ms());
            self.told_inside(id, subagent, |talk| finish(talk).into_iter().collect());
        }
    }

    fn open_subagent(&mut self, id: SessionId, subagent: &Id) -> Option<&mut Open> {
        let subagent = subagent.as_str();
        let all = self.sessions.subagents(id)?;
        if !all.0.contains_key(subagent) {
            if all.0.len() >= MAX_OPEN {
                return None;
            }
            let saved = self.store.subagent(id, subagent);
            let saved = saved.inspect_err(|e| eprintln!("stardustd: {id}: {}", explain(e)));
            let transcript = saved.ok()?.unwrap_or_default();
            let open = Open { transcript, names: Names::default(), unsaved: false };
            self.sessions.subagents(id)?.0.insert(subagent.into(), open);
        }
        self.sessions.subagents(id)?.0.get_mut(subagent)
    }

    fn told_inside(
        &mut self,
        id: SessionId,
        subagent: &Id,
        say: impl FnOnce(&Transcript) -> Vec<Write>,
    ) {
        let Some(open) = self.open_subagent(id, subagent) else { return };
        let mut fresh = vec![];
        for write in say(&open.transcript) {
            match open.transcript.write(write.clone()) {
                Ok(true) => fresh.push(write),
                Ok(false) => {}
                Err(e) => eprintln!("stardustd: {id}: {subagent}: {e}"),
            }
        }
        if fresh.is_empty() {
            return;
        }
        open.transcript.trim_to(MAX_BYTES);
        open.unsaved = true;
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.send_writes(id.into(), subagent, 1, fresh);
    }

    pub(super) fn send_writes(&mut self, run: RunId, step: &Id, attempt: u32, writes: Vec<Write>) {
        let here = |w: &Watcher| w.run == run && w.step == *step;
        if writes.is_empty() || !self.watchers.iter().any(here) {
            return;
        }
        for writes in batches(writes) {
            let message = ServerMessage::Writes { run, step: step.clone(), attempt, writes };
            self.send_watchers(run, step, &message);
        }
    }

    pub(super) fn send_watchers(&mut self, run: RunId, step: &Id, message: &ServerMessage) {
        let here = |w: &Watcher| w.run == run && w.step == *step;
        if self.watchers.iter().any(here) {
            let line = encode(message);
            self.watchers.retain(|w| !here(w) || w.outbox.send_line(&line));
        }
    }

    pub(super) fn follow(&mut self, respond: Responder, run: RunId, step: Id) {
        let read = match run {
            RunId::Session(id) => self.transcript(id, &step),
            RunId::Workflow(id) => self.tools(id, &step),
            RunId::External(id) => self.external_step(id, &step),
        };
        if let Some(outbox) = respond.outbox() {
            let outbox = outbox.clone();
            self.leave(&outbox, run, &step);
            if let RunId::Session(id) = run
                && step == Id::chat()
                && let Some(record) = self.sessions.record(id)
            {
                outbox.send(&ServerMessage::Queue { run, queue: record.queue.clone() });
            }
            if read.is_ok() {
                let followed = self.watchers.iter().filter(|w| w.outbox.same(&outbox)).count();
                if followed >= MAX_FOLLOWED
                    && let Some(oldest) = self.watchers.iter().position(|w| w.outbox.same(&outbox))
                {
                    self.watchers.remove(oldest);
                }
                self.watchers.push(Watcher { outbox, run, step });
            }
        }
        respond.send(read.map_err(failure));
    }

    fn tools(&mut self, id: JobId, step: &Id) -> Result<Reply> {
        let node = self.record(id)?.job.node(&orders::node_id(step)?)?;
        let (attempt, transcript) = (node.attempt, node.transcript());
        Ok(Reply::Transcript { attempt, transcript, offered: true })
    }

    pub(super) fn tools_ended(&mut self, id: JobId, node: &NodeId) {
        let Some(record) = self.records.get(&id) else { return };
        let Ok(node) = record.job.node(node) else { return };
        if node.status != NodeStatus::Failed {
            return;
        }
        let Some((at, outcome)) = node.ended_at.zip(node.outcome()) else { return };
        let (step, attempt) = (Id::from(&node.spec.id), node.attempt);
        let end = Write::Finished { at, outcome, result: String::new() };
        self.send_writes(id.into(), &step, attempt, vec![end]);
    }

    pub(super) fn leave(&mut self, outbox: &Outbox, run: RunId, step: &Id) {
        let left = |w: &Watcher| w.outbox.same(outbox) && w.run == run && w.step == *step;
        self.watchers.retain(|w| w.outbox.is_open() && !left(w));
    }

    fn transcript(&mut self, id: SessionId, step: &Id) -> Result<Reply> {
        let record = &self.chat(id)?.record;
        let offered = session::shows_subagents(record.engine().backend);
        let reply = |transcript| Ok(Reply::Transcript { attempt: 1, transcript, offered });
        if *step == Id::chat() {
            return reply(record.transcript().clone());
        }
        let working = record.idle().is_err();
        let open = self.sessions.subagents(id).and_then(|all| all.0.get(step.as_str()));
        if let Some(open) = open {
            return reply(open.transcript.clone());
        }
        let mut transcript = self.store.subagent(id, step.as_str())?.unwrap_or_default();
        if !working && transcript.is_working() {
            let turns = &self.chat(id)?.record.transcript().turns;
            let ended = turns.iter().rev().find_map(|turn| turn.ended).map(|end| end.at);
            let end = transcript.finishing(Outcome::Failed, None, ended.unwrap_or_else(now_ms));
            end.into_iter().for_each(|write| drop(transcript.write(write)));
        }
        reply(transcript)
    }
}
