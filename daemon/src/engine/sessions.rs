use anyhow::ensure;
use stardust_core::{
    Conversation, Engine as Tool, Entry, Place, Session, SessionId, SessionStatus, Update,
    WorktreeEntry, WorktreeId, protocol::AgentCommand, split_text,
};
use stardust_runtime::{
    git::{Checkout as Folder, OWN, Worktree as Checkout},
    session::{self, Input, Message, SessionEvent, SessionRequest},
};

use super::{
    projects::open_repo,
    subagents::{Subagents, update},
    worktrees::worktree_target,
    *,
};
use crate::{
    attachments::{self, Attached},
    store::SessionRecord,
    text::reveal,
};

const MAX_SESSIONS: usize = 100;
const MAX_ARCHIVED: usize = 300;
const FLUSH: Duration = Duration::from_millis(50);
const MAX_BATCH_TEXT: usize = 128 * 1024;

pub enum Opening {
    Apart((PathBuf, String, String)),
    InPlace(PathBuf, Folder),
    Inside(WorktreeId),
}

pub enum SessionMsg {
    Opened { respond: Responder, engine: Tool, text: String, result: Result<(Opening, Attached)> },
    Attached { respond: Responder, session: SessionId, text: String, result: Result<Attached> },
    Events { session: SessionId, run: u32, events: Vec<SessionEvent> },
    Ended { session: SessionId, run: u32, result: Result<()> },
    Deleted { session: SessionId },
}

struct Live {
    run: u32,
    started_at: u64,
    input: mpsc::Sender<Input>,
    cancel: CancellationToken,
}

pub(super) struct Chat {
    pub(super) record: SessionRecord,
    subagents: Subagents,
    live: Option<Live>,
    stopping: bool,
    ending: Option<SessionStatus>,
    using: Tool,
    past_cost_usd: f64,
    turn_from_usd: f64,
    closing: Option<Vec<Responder>>,
    deleting: bool,
}

#[derive(Default)]
pub struct Sessions {
    chats: BTreeMap<SessionId, Chat>,
    next: u32,
    next_run: u32,
    pub unsaved: HashSet<SessionId>,
    pub removed: Vec<SessionId>,
}

impl Sessions {
    pub fn new(records: Vec<SessionRecord>, next: u32) -> Self {
        let mut sessions = Self { next, ..Self::default() };
        for mut record in records {
            let id = record.session.id;
            if !record.session.status.waiting() {
                record.session.finish(SessionStatus::Failed);
                record.conversation.apply(Update::StepsStopped);
                let failure = Problem::StardustClosed.into();
                record.conversation.apply(Update::Add { entry: Entry::Problem { failure } });
                let status = SessionStatus::Failed;
                let ended = Update::TurnEnded { status, cost_usd: 0., at: now_ms() };
                record.conversation.apply(ended);
                sessions.unsaved.insert(id);
            }
            record.conversation.refit();
            let past_cost_usd = record.session.cost_usd;
            let using = record.session.engine.clone();
            let chat = Chat {
                record,
                subagents: Subagents::default(),
                using,
                live: None,
                stopping: false,
                ending: None,
                past_cost_usd,
                turn_from_usd: past_cost_usd,
                closing: None,
                deleting: false,
            };
            sessions.chats.insert(id, chat);
        }
        sessions
    }

    pub fn list(&self) -> Vec<Session> {
        self.chats.values().map(|c| c.record.session.clone()).collect()
    }

    pub fn record(&self, id: SessionId) -> Option<&SessionRecord> {
        self.chats.get(&id).map(|c| &c.record)
    }

    pub fn subagents(&mut self, id: SessionId) -> Option<&mut Subagents> {
        self.chats.get_mut(&id).map(|c| &mut c.subagents)
    }

    pub fn unsaved_subagents(&self) -> impl Iterator<Item = (SessionId, &str, &Conversation)> {
        let all = self.chats.iter();
        all.flat_map(|(id, chat)| chat.subagents.unsaved().map(|(sub, c)| (*id, sub, c)))
    }

    pub fn subagents_saved(&mut self) {
        self.chats.values_mut().for_each(|c| c.subagents.saved());
    }

    pub fn any_in(&self, worktree: WorktreeId) -> bool {
        self.chats.values().any(|c| c.record.session.worktree == worktree)
    }

    pub fn title_in(&self, worktree: WorktreeId) -> Option<String> {
        let sessions = self.chats.values().map(|c| &c.record.session);
        let here = sessions.filter(|s| s.worktree == worktree);
        here.max_by_key(|s| !s.archived).map(|s| s.title.clone())
    }

    pub fn cancel_all(&self) {
        self.chats.values().filter_map(|c| c.live.as_ref()).for_each(|l| l.cancel.cancel());
    }

    pub fn warming(&self, now: u64) -> u64 {
        let live = self.chats.values().filter_map(|c| c.live.as_ref());
        live.filter(|l| l.started_at + WARMUP_MS > now).count() as u64
    }

    pub fn busy(&self) -> bool {
        self.chats
            .values()
            .any(|c| c.live.is_some() || c.closing.is_some() || !c.record.session.status.waiting())
    }
}

impl Chat {
    fn session(&mut self) -> &mut Session {
        &mut self.record.session
    }

    fn choose(&mut self, engine: Tool) {
        let before = self.record.session.choose(engine);
        let accepted = self.record.accepted.take().unwrap_or(before);
        self.record.accepted = Some(accepted).filter(|kept| *kept != self.record.session.engine);
    }

    fn accept(&mut self) {
        let differs = self.using != self.record.session.engine;
        self.record.accepted = differs.then(|| self.using.clone());
    }

    fn refuse(&mut self, refused: &Tool, kept: Tool) {
        self.using = kept.clone();
        if self.record.session.engine == *refused {
            self.record.session.choose(kept);
        }
        self.accept();
    }
}

pub(super) fn batches(updates: Vec<Update>) -> Vec<Vec<Update>> {
    let (mut all, mut bytes) = (vec![vec![]], 0);
    let mut add = |update, len| {
        if bytes + len > MAX_RAW_BYTES {
            all.push(vec![]);
            bytes = 0;
        }
        bytes += len;
        all.last_mut().expect("nunca está vacío").push(update);
    };
    for update in updates {
        match update {
            Update::Text { text } => {
                let mut rest = text.as_str();
                while !rest.is_empty() {
                    let (now, next) = split_text(rest, MAX_BATCH_TEXT);
                    add(Update::Text { text: now.into() }, now.len());
                    rest = next;
                }
            }
            update => add(update, MAX_TEXT_BYTES),
        }
    }
    all
}

fn title(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    let line = visible_line(line);
    match line.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

pub(super) fn shown(error: &Failure) -> Failure {
    map_text(error, &|s| clip(&reveal(s), MAX_TEXT_BYTES))
}

fn check_message(text: &str, files: usize) -> Result<()> {
    if (text.trim().is_empty() && files == 0) || text.len() > MAX_PROMPT_BYTES {
        bail!(Problem::MessageLength { max: MAX_PROMPT_BYTES as u32 });
    }
    Ok(())
}

async fn attach(files: Vec<PathBuf>, project: Option<PathBuf>, store: PathBuf) -> Result<Attached> {
    spawn_blocking(move || attachments::attach(&files, project.as_deref(), &store)).await?
}

impl<B: Backend> Engine<B> {
    pub(super) fn open_session(
        &mut self,
        respond: Responder,
        (place, base, new_worktree): (Place, Option<String>, bool),
        engine: Tool,
        (text, files): (String, Vec<PathBuf>),
    ) {
        let checked = attachments::check(&files);
        let checked = checked.and_then(|()| self.can_open(&engine, &text, files.len()));
        let allowed = checked.and_then(|()| match place {
            Place::Worktree { worktree } => {
                self.find_folder(worktree);
                self.worktree(worktree)?.can_enter()?;
                Ok((None, Some(worktree)))
            }
            place => Ok((Some(self.repo_of(place)?), None)),
        });
        let store = self.attachments();
        let (tx, attached) = (self.tx.clone(), Attached::default());
        let repo = match allowed {
            Ok((Some(repo), _)) => repo,
            Ok((None, worktree)) => {
                let worktree = worktree.expect("sin repositorio hay worktree");
                if files.is_empty() {
                    let session = self.add_session(worktree, engine, text, attached);
                    return respond.send(Ok(Reply::SessionOpened { session }));
                }
                let project = self.worktrees.get(worktree).map(|w| w.path.clone());
                spawn_local(async move {
                    let result = guard(attach(files, project, store)).await;
                    let result = result.map(|attached| (Opening::Inside(worktree), attached));
                    let msg = SessionMsg::Opened { respond, engine, text, result };
                    let _ = tx.send(Msg::Session(msg)).await;
                });
                return;
            }
            Err(e) => return respond.send(Err(failure(e))),
        };
        let free = self.checkout_free(&repo);
        let backend = self.backend.clone();
        spawn_local(async move {
            let work = async move {
                if new_worktree {
                    let opening = Opening::Apart(open_repo(&*backend, &repo, base).await?);
                    return Ok((opening, None));
                }
                if let Some(branch) = base.clone().filter(|base| base.starts_with(OWN)) {
                    bail!(Problem::WorkBranch { branch });
                }
                let repo = repo.canonicalize().because(Problem::CannotOpenRepository)?;
                let folder = backend.checkout(&repo, base.as_deref(), free).await?;
                Ok((Opening::InPlace(repo.clone(), folder), Some(repo)))
            };
            let opened = guard(limited(READ_LIMIT, Action::OpenRepository, work)).await;
            let result = match opened {
                Ok((opening, _)) if files.is_empty() => Ok((opening, attached)),
                Ok((opening, project)) => {
                    let attached = guard(attach(files, project, store)).await;
                    attached.map(|attached| (opening, attached))
                }
                Err(e) => Err(e),
            };
            let msg = SessionMsg::Opened { respond, engine, text, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn can_open(&self, engine: &Tool, text: &str, files: usize) -> Result<()> {
        check_message(text, files)?;
        self.room_for_agent()?;
        self.room_for_session()?;
        engine.check().map_err(Problem::Spec)?;
        if !stardust_runtime::session::supports(engine.backend) {
            bail!(Problem::NoSessions { tool: engine.backend });
        }
        Ok(())
    }

    fn room_for_session(&self) -> Result<()> {
        ensure!(self.backend.isolates(), Problem::NoIsolation);
        let active = self.sessions.chats.values().filter(|c| !c.record.session.archived);
        if active.count() >= MAX_SESSIONS {
            bail!(Problem::TooManySessions);
        }
        Ok(())
    }

    fn room_for_agent(&self) -> Result<()> {
        ensure!(self.backend.isolates(), Problem::NoIsolation);
        let needed = self.config.reserve_mb + self.config.per_node_mb;
        let free = self.free_mb();
        if free < needed {
            bail!(Problem::NoMemory { free, needed });
        }
        Ok(())
    }

    pub(super) fn chat(&mut self, id: SessionId) -> Result<&mut Chat> {
        self.sessions
            .chats
            .get_mut(&id)
            .filter(|c| c.closing.is_none())
            .because(Problem::UnknownSession { session: id })
    }

    pub(super) fn session_msg(&mut self, msg: SessionMsg) {
        match msg {
            SessionMsg::Opened { respond, engine, text, result } => {
                let opened = result.and_then(|(from, attached)| {
                    self.can_open(&engine, &text, attached.files().len())?;
                    let worktree = match from {
                        Opening::Apart(from) => self.add_worktree(from),
                        Opening::InPlace(repo, folder) => self.use_checkout(repo, folder),
                        Opening::Inside(worktree) => {
                            self.worktree(worktree)?.can_enter()?;
                            worktree
                        }
                    };
                    Ok(self.add_session(worktree, engine, text, attached))
                });
                let reply = opened.map(|session| Reply::SessionOpened { session });
                respond.send(reply.map_err(failure));
            }
            SessionMsg::Attached { respond, session, text, result } => {
                let said = result.and_then(|attached| self.say(session, text, attached));
                respond.send(said.map(|()| Reply::Done).map_err(failure));
            }
            SessionMsg::Events { session, run, events } => self.heard(session, run, events),
            SessionMsg::Ended { session, run, result } => self.agent_ended(session, run, result),
            SessionMsg::Deleted { session } => self.session_deleted(session),
        }
    }

    pub(super) fn attach_and_say(
        &mut self,
        respond: Responder,
        id: SessionId,
        (text, files): (String, Vec<PathBuf>),
    ) {
        let checked = attachments::check(&files).and_then(|()| {
            check_message(&text, files.len())?;
            let session = &self.chat(id)?.record.session;
            session.idle()?;
            Ok(session.worktree)
        });
        let worktree = match checked {
            Ok(worktree) => worktree,
            Err(e) => return respond.send(Err(failure(e))),
        };
        let project = self.worktrees.get(worktree).map(|w| w.path.clone());
        let (store, tx) = (self.attachments(), self.tx.clone());
        spawn_local(async move {
            let result = guard(attach(files, project, store)).await;
            let msg = SessionMsg::Attached { respond, session: id, text, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    pub(super) fn attachments(&self) -> PathBuf {
        self.config.data_dir.join("adjuntos")
    }

    fn attachments_of(&self, id: SessionId) -> PathBuf {
        self.attachments().join(id.0.to_string())
    }

    fn add_session(
        &mut self,
        worktree: WorktreeId,
        engine: Tool,
        text: String,
        attached: Attached,
    ) -> SessionId {
        let used = |id| self.session_state(id).exists() || self.attachments_of(id).exists();
        let id = (self.sessions.next..).map(SessionId).find(|id| !used(*id));
        let id = id.expect("hay números de sobra");
        self.sessions.next = id.0;
        self.sessions.next += 1;
        let title = match attached.files() {
            [first, ..] if text.trim().is_empty() => title(&first.name),
            _ => title(&text),
        };
        let session = Session {
            id,
            title: title.clone(),
            worktree,
            engine,
            status: SessionStatus::Failed,
            archived: false,
            model: None,
            cost_usd: 0.,
            created_at: now_ms(),
            subagents: vec![],
        };
        let using = session.engine.clone();
        let conversation = Conversation::default();
        let record = SessionRecord { session, conversation, resume: None, accepted: None };
        let chat = Chat {
            record,
            subagents: Subagents::default(),
            using,
            live: None,
            stopping: false,
            ending: None,
            past_cost_usd: 0.,
            turn_from_usd: 0.,
            closing: None,
            deleting: false,
        };
        self.sessions.chats.insert(id, chat);
        self.event(id, EventKind::Spawn, Notice::SessionOpened { title });
        if let Err(e) = self.say(id, text, attached) {
            let failure = shown(&failure(e));
            self.told(id, vec![Update::Add { entry: Entry::Problem { failure } }]);
            self.session_changed(id);
        }
        id
    }

    pub(super) fn say(
        &mut self,
        id: SessionId,
        text: String,
        mut attached: Attached,
    ) -> Result<()> {
        check_message(&text, attached.files().len())?;
        let session = &self.chat(id)?.record.session;
        session.idle()?;
        let (worktree, archived) = (session.worktree, session.archived);
        if archived {
            self.room_for_session()?;
        }
        self.find_folder(worktree);
        let place = self.worktree(worktree)?;
        place.can_enter()?;
        let ready = place.ready;
        attached.move_into(&self.attachments_of(id))?;
        let files = attached.files().to_vec();
        let message = Message { text: text.clone(), files: files.clone() };
        let chat = self.chat(id)?;
        let running = chat.live.is_some();
        let messages =
            [Input::Engine(chat.session().engine.clone()), Input::Message(message.clone())];
        let send = |live: &Live| messages.into_iter().all(|m| live.input.try_send(m).is_ok());
        let sent = ready && chat.live.as_ref().is_some_and(send);
        if running && !sent {
            bail!(Problem::AgentClosing);
        }
        if !sent {
            self.room_for_agent()?;
        }
        let entry = self.worktree(worktree)?.enter(id)?;
        self.worktree_changed(worktree);
        if !sent {
            self.start_agent(id, message, entry);
        }
        let chat = self.chat(id)?;
        chat.session().start()?;
        chat.stopping = false;
        chat.using = chat.record.session.engine.clone();
        chat.turn_from_usd = chat.record.session.cost_usd;
        attached.keep();
        self.told(id, vec![Update::TurnStarted { text: reveal(&text), files, at: now_ms() }]);
        self.session_changed(id);
        Ok(())
    }

    fn start_agent(&mut self, id: SessionId, message: Message, entry: WorktreeEntry) {
        self.sessions.next_run += 1;
        let run = self.sessions.next_run;
        let limits = self.config.limits;
        let (state, attachments) = (self.session_state(id), self.attachments_of(id));
        let worktree = self.sessions.chats[&id].record.session.worktree;
        let worktree = self.worktrees.get(worktree).expect("acaba de entrar en él").clone();
        let trees = self.trees_of(&worktree);
        let backend = self.sessions.chats[&id].record.session.engine.backend;
        let known = self.commands.iter().find(|c| c.backend == backend && c.repo == worktree.repo);
        let commands = known.map(|c| c.commands.clone());
        let chat = self.sessions.chats.get_mut(&id).expect("quien llama la ha encontrado");
        let history = session::history(&chat.record.conversation);
        let (input, inputs) = mpsc::channel(8);
        let engine = chat.record.session.engine.clone();
        let _ = input.try_send(Input::Engine(engine.clone()));
        let _ = input.try_send(Input::Message(message));
        let cancel = CancellationToken::new();
        chat.live = Some(Live { run, started_at: now_ms(), input, cancel: cancel.clone() });
        chat.past_cost_usd = chat.record.session.cost_usd;
        let request = SessionRequest {
            name: format!("sesion{}-{run}-{}", id.0, now_ms()),
            engine: chat.record.accepted.clone().unwrap_or(engine),
            repo: worktree.repo.clone(),
            worktree: worktree.path.clone(),
            trees,
            state,
            attachments,
            resume: chat.record.resume.clone(),
            history,
            commands,
            limits,
        };
        let agent = Agent {
            session: id,
            run,
            target: worktree_target(&worktree),
            worktree: worktree.id,
            create: (entry == WorktreeEntry::Create).then_some(Checkout {
                path: worktree.path,
                branch: worktree.branch,
                base: worktree.tip,
            }),
            git_limit: self.config.git_limit,
            tx: self.tx.clone(),
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { agent.run(&*backend, request, inputs, cancel).await };
            let result = guard(work).await;
            let msg = SessionMsg::Ended { session: id, run, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn session_state(&self, id: SessionId) -> PathBuf {
        self.config.data_dir.join("sesiones").join(id.0.to_string())
    }

    pub(super) fn interrupt(&mut self, id: SessionId) -> Result<()> {
        let chat = self.chat(id)?;
        if chat.record.session.status.waiting() {
            bail!(Problem::NotWorking);
        }
        let live = chat.live.as_ref().because(Problem::AgentStarting)?;
        if chat.stopping || live.input.try_send(Input::Interrupt).is_err() {
            live.cancel.cancel();
        }
        chat.stopping = true;
        Ok(())
    }

    fn is_live(&self, id: SessionId, run: u32) -> bool {
        let live = self.sessions.chats.get(&id).and_then(|c| c.live.as_ref());
        live.is_some_and(|l| l.run == run)
    }

    fn heard(&mut self, id: SessionId, run: u32, events: Vec<SessionEvent>) {
        if !self.is_live(id, run) {
            return;
        }
        let mut updates = vec![];
        for event in events {
            let update = match event {
                SessionEvent::Subagent { id: subagent, event } => {
                    self.heard_inside(id, subagent, *event);
                    continue;
                }
                SessionEvent::Started { id: resume } => {
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    chat.record.resume = Some(resume);
                    self.sessions.unsaved.insert(id);
                    self.urgent = true;
                    continue;
                }
                SessionEvent::Relayed => {
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    chat.record.resume = None;
                    self.sessions.unsaved.insert(id);
                    Update::Add { entry: Entry::Note { notice: Notice::AgentReplaced } }
                }
                SessionEvent::Refused { refused, kept } => {
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    chat.refuse(&refused, kept.clone());
                    self.session_changed(id);
                    let notice = Notice::ModelRefused { refused, kept };
                    Update::Add { entry: Entry::Note { notice } }
                }
                SessionEvent::Model(model) => {
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    let model = Some(clip(&visible_line(&model), 100));
                    if chat.session().model != model {
                        chat.session().model = model;
                        self.session_changed(id);
                    }
                    continue;
                }
                SessionEvent::Commands(commands) => {
                    self.offers(id, commands);
                    continue;
                }
                SessionEvent::Usage(_) | SessionEvent::Asked(_) => continue,
                SessionEvent::Text(text) => match updates.last_mut() {
                    Some(Update::Text { text: all }) => {
                        all.push_str(&text);
                        continue;
                    }
                    _ => Update::Text { text },
                },
                step @ SessionEvent::Step { .. } => update(step).expect("un paso se cuenta"),
                SessionEvent::StepEnded { id: step, failed } => {
                    self.subagent_ended(id, &step, failed);
                    Update::StepEnded { id: step, failed }
                }
                SessionEvent::TurnEnded { cost_usd, error } => {
                    self.told(id, std::mem::take(&mut updates));
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    let cost = chat.past_cost_usd + cost_usd;
                    chat.session().cost_usd = chat.session().cost_usd.max(cost);
                    if error.is_none() {
                        chat.accept();
                    }
                    self.end_turn(id, error);
                    continue;
                }
            };
            updates.push(update);
        }
        self.told(id, updates);
    }

    fn offers(&mut self, id: SessionId, commands: Vec<AgentCommand>) {
        let session = &self.sessions.chats[&id].record.session;
        let backend = session.engine.backend;
        let Some(worktree) = self.worktrees.get(session.worktree) else { return };
        let offered = AgentCommands { backend, repo: worktree.repo.clone(), commands };
        if self.commands.contains(&offered) {
            return;
        }
        self.commands.retain(|c| c.backend != backend || c.repo != offered.repo);
        self.commands.push(offered.clone());
        self.commands.drain(..self.commands.len().saturating_sub(MAX_COMMAND_LISTS));
        if let Err(e) = self.store.save_commands(&self.commands) {
            eprintln!("stardustd: {}", t!(daemon.unsaved, error = explain(&e)));
        }
        self.broadcast(|| ServerMessage::Commands { offered });
    }

    fn end_turn(&mut self, id: SessionId, error: Option<Failure>) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        if chat.record.session.status.waiting() || chat.ending.is_some() {
            return;
        }
        let stopped = std::mem::take(&mut chat.stopping);
        let status = match &error {
            _ if stopped => SessionStatus::Stopped,
            error => SessionStatus::after(error.as_ref()),
        };
        let entry = match error {
            _ if stopped => Some(Entry::Note { notice: Notice::TurnStopped }),
            Some(e) => Some(Entry::Problem { failure: shown(&e) }),
            None => None,
        };
        chat.ending = Some(status);
        let unfinished = if stopped { status } else { SessionStatus::Failed };
        let worktree = chat.record.session.worktree;
        let mut updates = vec![Update::StepsStopped];
        updates.extend(entry.map(|entry| Update::Add { entry }));
        self.told(id, updates);
        self.close_subagents(id, unfinished);
        if !self.leave_worktree(worktree, id) {
            self.finish_turn(id);
        }
    }

    fn finish_turn(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        let Some(status) = chat.ending.take() else { return };
        chat.session().finish(status);
        let cost_usd = (chat.record.session.cost_usd - chat.turn_from_usd).max(0.);
        self.told(id, vec![Update::TurnEnded { status, cost_usd, at: now_ms() }]);
        match status {
            SessionStatus::Failed => self.event(id, EventKind::Fault, Notice::TurnFailed),
            SessionStatus::Limit => {
                self.event(id, EventKind::Fault, Notice::LimitReached);
            }
            _ => {}
        }
        self.session_changed(id);
        if self.sessions.chats[&id].closing.is_some() {
            self.close_now(id);
        }
    }

    fn sessions_in(&self, worktree: WorktreeId) -> Vec<SessionId> {
        let here = |c: &&Chat| c.record.session.worktree == worktree;
        self.sessions.chats.values().filter(here).map(|c| c.record.session.id).collect()
    }

    pub(super) fn finish_turns_in(&mut self, worktree: WorktreeId, problem: Option<Failure>) {
        for id in self.sessions_in(worktree) {
            if self.sessions.chats[&id].ending.is_none() {
                continue;
            }
            if let Some(failure) = problem.clone() {
                self.told(id, vec![Update::Add { entry: Entry::Problem { failure } }]);
            }
            self.finish_turn(id);
        }
    }

    pub(super) fn tell_sessions_in(&mut self, worktree: WorktreeId, update: &Update) {
        for id in self.sessions_in(worktree) {
            self.told(id, vec![update.clone()]);
        }
    }

    pub(super) fn cancel_agents_in(&self, worktree: WorktreeId) -> bool {
        let here = self.sessions.chats.values().filter(|c| c.record.session.worktree == worktree);
        let live = here.filter_map(|c| c.live.as_ref());
        live.map(|l| l.cancel.cancel()).count() > 0
    }

    fn agent_ended(&mut self, id: SessionId, run: u32, result: Result<()>) {
        if !self.is_live(id, run) {
            return;
        }
        let chat = self.sessions.chats.get_mut(&id).expect("está viva");
        chat.live = None;
        let (closing, worktree) = (chat.closing.is_some(), chat.record.session.worktree);
        let error = match result {
            Ok(()) => Problem::AgentClosed.into(),
            Err(e) => failure(e),
        };
        self.end_turn(id, Some(error));
        if closing {
            self.close_now(id);
        }
        if self.worktrees.is_retiring(worktree) {
            self.retire_now(worktree);
        }
    }

    fn told(&mut self, id: SessionId, updates: Vec<Update>) {
        if updates.is_empty() {
            return;
        }
        if !self.sessions.chats.contains_key(&id) {
            return;
        }
        let step = |update: &Update| {
            matches!(
                update,
                Update::Add { entry: Entry::Step { .. } }
                    | Update::StepEnded { .. }
                    | Update::StepsStopped
            )
        };
        let steps = updates.iter().any(step);
        for updates in batches(updates) {
            let chat = self.sessions.chats.get_mut(&id).expect("existe");
            for update in &updates {
                chat.record.conversation.apply(update.clone());
            }
            self.broadcast(|| ServerMessage::Conversation { session: id, updates });
        }
        if steps {
            let chat = self.sessions.chats.get_mut(&id).expect("existe");
            let subagents = chat.record.conversation.subagents();
            if chat.record.session.subagents != subagents {
                chat.session().subagents = subagents;
                self.session_changed(id);
            }
        }
        self.sessions.unsaved.insert(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
    }

    fn session_changed(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get(&id) else { return };
        let session = chat.record.session.clone();
        self.broadcast(|| ServerMessage::Session { session });
        self.sessions.unsaved.insert(id);
        self.urgent = true;
    }

    pub(super) fn conversation(&mut self, id: SessionId) -> Result<Reply> {
        let conversation = self.chat(id)?.record.conversation.clone();
        Ok(Reply::Conversation { conversation })
    }

    pub(super) fn set_engine(&mut self, id: SessionId, engine: Tool) -> Result<()> {
        engine.check().map_err(Problem::Spec)?;
        let chat = self.chat(id)?;
        let now = &chat.record.session.engine;
        if engine.backend != now.backend {
            bail!(Problem::OtherAgent { tool: now.backend });
        }
        if engine != *now {
            chat.choose(engine);
            self.session_changed(id);
        }
        Ok(())
    }

    pub(super) fn rename_session(&mut self, id: SessionId, new: &str) -> Result<()> {
        let new = title(new);
        if new.is_empty() {
            bail!(Problem::EmptyTitle);
        }
        self.chat(id)?.session().title = new;
        self.session_changed(id);
        Ok(())
    }

    pub(super) fn archive_session(&mut self, id: SessionId, archived: bool) -> Result<()> {
        let kept = self.sessions.chats.values().filter(|c| c.record.session.archived).count();
        if archived && kept >= MAX_ARCHIVED {
            bail!(Problem::TooManyArchived);
        }
        if !archived {
            self.room_for_session()?;
        }
        let chat = self.chat(id)?;
        chat.session().archive(archived)?;
        if archived && let Some(live) = &chat.live {
            live.cancel.cancel();
        }
        self.session_changed(id);
        let notice = if archived { Notice::SessionArchived } else { Notice::SessionRestored };
        self.event(id, EventKind::System, notice);
        Ok(())
    }

    pub(super) fn delete_session(&mut self, respond: Responder, id: SessionId) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else {
            return respond.send(Err(Problem::UnknownSession { session: id }.into()));
        };
        if let Some(waiting) = &mut chat.closing {
            return waiting.push(respond);
        }
        chat.closing = Some(vec![respond]);
        self.close_now(id);
    }

    fn close_now(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get(&id) else { return };
        match &chat.live {
            Some(live) => live.cancel.cancel(),
            None if chat.ending.is_some() || chat.deleting => {}
            None => self.remove_session(id),
        }
    }

    fn remove_session(&mut self, id: SessionId) {
        self.sessions.chats.get_mut(&id).expect("existe").deleting = true;
        let (folders, tx) = ([self.session_state(id), self.attachments_of(id)], self.tx.clone());
        spawn_local(async move {
            for path in folders {
                let folder = path.clone();
                let removed = spawn_blocking(move || fs::remove_dir_all(folder)).await;
                if let Ok(Err(e)) = removed
                    && e.kind() != ErrorKind::NotFound
                {
                    let problem = Problem::CannotDelete { path: (&path).into() };
                    let failure = failure(e.into()).under(problem);
                    eprintln!("stardustd: {id}: {}", stardust_texts::failure(&failure));
                }
            }
            let _ = tx.send(Msg::Session(SessionMsg::Deleted { session: id })).await;
        });
    }

    fn session_deleted(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.remove(&id) else { return };
        self.sessions.unsaved.remove(&id);
        self.sessions.removed.push(id);
        self.broadcast(|| ServerMessage::SessionDeleted { session: id });
        let title = chat.record.session.title.clone();
        self.event(id, EventKind::System, Notice::ConversationDeleted { title });
        for respond in chat.closing.unwrap_or_default() {
            respond.send(Ok(Reply::Done));
        }
        self.tidy(chat.record.session.worktree);
        self.urgent = true;
    }
}

struct Agent {
    session: SessionId,
    run: u32,
    target: Target,
    worktree: WorktreeId,
    create: Option<Checkout>,
    git_limit: Duration,
    tx: mpsc::Sender<Msg>,
}

impl Agent {
    async fn tell(&self, msg: SessionMsg) {
        let _ = self.tx.send(Msg::Session(msg)).await;
    }

    async fn run<B: Backend>(
        self,
        backend: &B,
        request: SessionRequest,
        inputs: mpsc::Receiver<Input>,
        cancel: CancellationToken,
    ) -> Result<()> {
        if let Some(Checkout { path, branch, base }) = &self.create {
            let base = std::slice::from_ref(base);
            let prepare = backend.prepare(&self.target, path, branch, base);
            limited(self.git_limit, Action::PrepareWorktree, prepare).await?;
            let created = WorktreeMsg::Created { worktree: self.worktree };
            let _ = self.tx.send(Msg::Worktree(created)).await;
        }
        let (events, mut heard) = mpsc::channel(256);
        let agent = backend.converse(request, inputs, events, cancel);
        let listen = async {
            while let Some(first) = heard.recv().await {
                let mut events = vec![first];
                let limit = Instant::now() + FLUSH;
                while !matches!(events.last(), Some(SessionEvent::TurnEnded { .. }))
                    && events.len() < 256
                    && let Ok(Some(event)) = timeout_at(limit, heard.recv()).await
                {
                    events.push(event);
                }
                let (session, run) = (self.session, self.run);
                self.tell(SessionMsg::Events { session, run, events }).await;
            }
        };
        tokio::join!(agent, listen).0
    }
}
