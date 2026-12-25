use stardust_core::{Conversation, Entry, SessionId, SessionStatus, Update};
use stardust_runtime::session::{self, SessionEvent};

use super::{sessions::batches, *};

const MAX_BYTES: usize = 128 * 1024;
const MAX_OPEN: usize = 100;

#[derive(Default)]
pub struct Subagents(BTreeMap<String, Open>);

struct Open {
    conversation: Conversation,
    unsaved: bool,
}

pub struct Watcher {
    outbox: Outbox,
    session: SessionId,
    subagent: String,
}

impl Subagents {
    pub fn unsaved(&self) -> impl Iterator<Item = (&str, &Conversation)> {
        let unsaved = self.0.iter().filter(|(_, open)| open.unsaved);
        unsaved.map(|(id, open)| (&id[..], &open.conversation))
    }

    pub fn saved(&mut self) {
        self.0.retain(|_, open| open.conversation.is_working());
        self.0.values_mut().for_each(|open| open.unsaved = false);
    }
}

pub fn update(event: SessionEvent) -> Option<Update> {
    match event {
        SessionEvent::Text(text) => Some(Update::Text { text }),
        SessionEvent::Step { id, tool, detail } => {
            let kind = tool_kind(&tool);
            let call = ToolCall { kind, tool, detail, started_at: Some(now_ms()), ended: None };
            Some(Update::Add { entry: Entry::Step(ToolStep { id, call }) })
        }
        SessionEvent::StepEnded { id, failed } => {
            Some(Update::StepEnded { id, end: ToolEnd { at: Some(now_ms()), failed } })
        }
        _ => None,
    }
}

fn close(status: SessionStatus, at: u64) -> Vec<Update> {
    vec![Update::StepsStopped { at }, Update::TurnEnded { status, cost_usd: None, at }]
}

impl<B: Backend> Engine<B> {
    pub(super) fn heard_inside(&mut self, id: SessionId, subagent: String, event: SessionEvent) {
        let ended = match &event {
            SessionEvent::StepEnded { id, failed } => Some((id.clone(), *failed)),
            _ => None,
        };
        let asked = match &event {
            SessionEvent::Asked(text) => Some(clip(text, MAX_PROMPT_BYTES)),
            _ => None,
        };
        let update = update(event);
        if asked.is_none() && update.is_none() {
            return;
        }
        let Some(open) = self.open_subagent(id, &subagent) else { return };
        let mut updates = vec![];
        if open.conversation.turns.is_empty() {
            let text = asked.unwrap_or_default();
            updates.push(Update::TurnStarted { text, files: vec![], at: now_ms() });
        } else if let Some(text) = asked {
            updates.push(Update::Add { entry: Entry::Person { text, files: vec![] } });
        }
        updates.extend(update);
        self.told_inside(id, &subagent, updates);
        if let Some((step, failed)) = ended {
            self.subagent_ended(id, &step, failed);
        }
    }

    pub(super) fn subagent_ended(&mut self, id: SessionId, subagent: &str, failed: bool) {
        let status = if failed { SessionStatus::Failed } else { SessionStatus::Done };
        self.close_subagent(id, subagent, status);
    }

    pub(super) fn close_subagents(&mut self, id: SessionId, status: SessionStatus) {
        let Some(open) = self.sessions.subagents(id) else { return };
        for subagent in open.0.keys().cloned().collect::<Vec<_>>() {
            self.close_subagent(id, &subagent, status);
        }
    }

    fn close_subagent(&mut self, id: SessionId, subagent: &str, status: SessionStatus) {
        let open = self.sessions.subagents(id).and_then(|all| all.0.get(subagent));
        if open.is_some_and(|open| open.conversation.is_working()) {
            self.told_inside(id, subagent, close(status, now_ms()));
        }
    }

    fn open_subagent(&mut self, id: SessionId, subagent: &str) -> Option<&mut Open> {
        let all = self.sessions.subagents(id)?;
        if !all.0.contains_key(subagent) {
            if all.0.len() >= MAX_OPEN {
                return None;
            }
            let kept = self.store.subagent(id, subagent).ok().flatten();
            let open = Open { conversation: kept.unwrap_or_default(), unsaved: false };
            self.sessions.subagents(id)?.0.insert(subagent.into(), open);
        }
        self.sessions.subagents(id)?.0.get_mut(subagent)
    }

    fn told_inside(&mut self, id: SessionId, subagent: &str, updates: Vec<Update>) {
        let Some(open) = self.open_subagent(id, subagent) else { return };
        for update in &updates {
            open.conversation.apply(update.clone());
        }
        open.conversation.trim(MAX_BYTES);
        open.unsaved = true;
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        let here = |w: &Watcher| w.session == id && w.subagent == subagent;
        if !self.watchers.iter().any(here) {
            return;
        }
        for updates in batches(updates) {
            let subagent = subagent.to_owned();
            let line = encode(&ServerMessage::Subagent { session: id, subagent, updates });
            self.watchers.retain(|w| !here(w) || w.outbox.send_line(&line));
        }
    }

    pub(super) fn read_subagent(&mut self, respond: Responder, id: SessionId, subagent: String) {
        let read = self.subagent(id, &subagent).map_err(failure);
        if let Some(outbox) = respond.outbox() {
            let outbox = outbox.clone();
            self.leave_subagent(&outbox);
            if read.is_ok() {
                self.watchers.push(Watcher { outbox, session: id, subagent });
            }
        }
        respond.send(read);
    }

    pub(super) fn leave_subagent(&mut self, outbox: &Outbox) {
        self.watchers.retain(|w| w.outbox.is_open() && !w.outbox.same(outbox));
    }

    fn subagent(&mut self, id: SessionId, subagent: &str) -> Result<Reply> {
        let session = &self.chat(id)?.record.session;
        let offered = session::shows_subagents(session.engine.backend);
        let working = !session.status.waiting();
        let open = self.sessions.subagents(id).and_then(|all| all.0.get(subagent));
        if let Some(open) = open {
            return Ok(Reply::Subagent { conversation: open.conversation.clone(), offered });
        }
        let mut conversation = self.store.subagent(id, subagent)?.unwrap_or_default();
        if !working && conversation.is_working() {
            let turns = &self.chat(id)?.record.conversation.turns;
            let ended = turns.iter().rev().find_map(|turn| turn.ended).map(|end| end.at);
            let at = ended.unwrap_or_else(now_ms);
            close(SessionStatus::Failed, at).into_iter().for_each(|u| conversation.apply(u));
        }
        Ok(Reply::Subagent { conversation, offered })
    }
}
