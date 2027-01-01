use anyhow::ensure;
use stardust_core::{
    Engine as Tool, PERMISSION_WAIT, Pause, PermissionDecision, PermissionMode, Place, SessionId,
    Spent, TaskKind, Worktree as Tree, WorktreeEntry, WorktreeId,
    protocol::AgentCommand,
    run::{Ask, Need, Outcome, Refused, Run as Outline, Transcript},
};
use stardust_runtime::{
    git::{Checkout as Folder, OWN, Worktree as Checkout},
    session::{self, Input, Message, SessionEvent, SessionRequest},
    task::TaskRequest,
};
use stardust_system::files;

use super::{
    projects::open_repo,
    subagents::{Subagents, call},
    tasks::{TaskMsg, perform},
    worktrees::worktree_target,
    *,
};
use crate::{
    attachments::{self, Attached},
    chat::{Names, SessionRecord},
    text::reveal,
};

const MAX_SESSIONS: usize = 100;
const MAX_ARCHIVED: usize = 300;
const FLUSH: Duration = Duration::from_millis(50);

pub enum Opening {
    Apart((PathBuf, String, String)),
    InPlace(PathBuf, Folder),
    Inside(WorktreeId),
}

pub enum SessionMsg {
    Opened {
        respond: Responder,
        engine: Tool,
        mode: Option<PermissionMode>,
        text: String,
        result: Result<(Opening, Attached)>,
    },
    Attached {
        respond: Responder,
        session: SessionId,
        text: String,
        result: Result<Attached>,
    },
    Events {
        session: SessionId,
        run: u32,
        events: Vec<SessionEvent>,
    },
    Ended {
        session: SessionId,
        run: u32,
        result: Result<()>,
    },
    Deleted {
        session: SessionId,
    },
}

struct Live {
    run: u32,
    started_at: u64,
    mode: PermissionMode,
    input: mpsc::Sender<Input>,
    cancel: CancellationToken,
    setup: Option<mpsc::Sender<Decision>>,
    setup_perm: Option<mpsc::Sender<PermissionDecision>>,
}

enum Decision {
    Retry(u32, TaskRequest),
    Skip,
}

struct Setup {
    run: u32,
    request: TaskRequest,
    decisions: mpsc::Receiver<Decision>,
    perm: Option<mpsc::Receiver<PermissionDecision>>,
}

pub(super) struct Chat {
    pub(super) record: SessionRecord,
    pub(super) names: Names,
    fresh: Vec<Write>,
    changed: bool,
    subagents: Subagents,
    live: Option<Live>,
    pending_perms: Vec<(Id, String)>,
    perm_seq: u64,
    stopping: bool,
    ending: Option<Outcome>,
    using: Tool,
    turn: Spent,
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
            if record.recover(now_ms()) {
                sessions.unsaved.insert(record.id);
            }
            sessions.chats.insert(record.id, Chat::new(record));
        }
        sessions
    }

    pub fn list(&self) -> Vec<Outline> {
        self.chats.values().map(|c| c.record.run.outline()).collect()
    }

    pub fn record(&self, id: SessionId) -> Option<&SessionRecord> {
        self.chats.get(&id).map(|c| &c.record)
    }

    pub fn subagents(&mut self, id: SessionId) -> Option<&mut Subagents> {
        self.chats.get_mut(&id).map(|c| &mut c.subagents)
    }

    pub fn unsaved_subagents(&self) -> impl Iterator<Item = (SessionId, &str, &Transcript)> {
        let all = self.chats.iter();
        all.flat_map(|(id, chat)| chat.subagents.unsaved().map(|(sub, c)| (*id, sub, c)))
    }

    pub fn subagents_saved(&mut self) {
        self.chats.values_mut().for_each(|c| c.subagents.saved());
    }

    pub fn any_in(&self, worktree: WorktreeId) -> bool {
        self.chats.values().any(|c| c.record.worktree() == worktree)
    }

    pub fn title_in(&self, worktree: WorktreeId) -> Option<String> {
        let here = self.chats.values().filter(|c| c.record.worktree() == worktree);
        let last = here.map(|c| &c.record.run).max_by_key(|run| !run.archived());
        last.map(|run| run.title().to_owned())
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
            .any(|c| c.live.is_some() || c.closing.is_some() || c.record.idle().is_err())
    }
}

impl Chat {
    pub(super) fn is_live(&self) -> bool {
        self.live.is_some()
    }

    fn new(record: SessionRecord) -> Self {
        let using = record.engine().clone();
        Self {
            record,
            names: Names::default(),
            fresh: vec![],
            changed: false,
            subagents: Subagents::default(),
            using,
            live: None,
            pending_perms: vec![],
            perm_seq: 0,
            stopping: false,
            ending: None,
            turn: Spent::default(),
            closing: None,
            deleting: false,
        }
    }

    fn choose(&mut self, engine: Tool) {
        let before = self.record.engine().clone();
        self.record.choose(engine);
        let accepted = self.record.accepted.take().unwrap_or(before);
        self.record.accepted = Some(accepted).filter(|kept| kept != self.record.engine());
    }

    fn accept(&mut self) {
        let differs = self.using != *self.record.engine();
        self.record.accepted = differs.then(|| self.using.clone());
    }

    fn refuse(&mut self, refused: &Tool, kept: Tool) {
        self.using = kept.clone();
        if self.record.engine() == refused {
            self.record.choose(kept);
        }
        self.accept();
    }
}

pub(super) fn batches(writes: Vec<Write>) -> Vec<Vec<Write>> {
    let (mut all, mut bytes) = (vec![vec![]], 0);
    for write in writes {
        let len = json_len(&write);
        if bytes + len > MAX_LINE_BYTES / 2 {
            all.push(vec![]);
            bytes = 0;
        }
        bytes += len;
        all.last_mut().expect("nunca está vacío").push(write);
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

pub(super) fn check_message(text: &str, files: usize) -> Result<()> {
    if (text.trim().is_empty() && files == 0) || text.len() > MAX_PROMPT_BYTES {
        bail!(Problem::MessageLength { max: MAX_PROMPT_BYTES as u32 });
    }
    Ok(())
}

fn note(notice: Notice) -> Content {
    Content::Note { notice }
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
        mode: Option<PermissionMode>,
        (text, files): (String, Vec<PathBuf>),
    ) {
        let checked = attachments::check(&files);
        let allowed = checked.and_then(|()| {
            self.admits(mode)?;
            let (repo_opt, worktree_opt, repo_for_mode) = match place {
                Place::Worktree { worktree } => {
                    self.find_folder(worktree);
                    let wt = self.worktree(worktree)?;
                    wt.can_enter()?;
                    (None, Some(worktree), wt.repo.clone())
                }
                place => {
                    let repo = self.repo_of(place)?;
                    (Some(repo.clone()), None, repo)
                }
            };
            let mode = self.starting_mode(mode, &repo_for_mode, &[engine.backend]);
            let resolved = self.permission_mode_of(mode, &repo_for_mode);
            self.can_open(&engine, resolved, &text, files.len())?;
            Ok((repo_opt, worktree_opt))
        });
        let store = self.attachments();
        let (tx, attached) = (self.tx.clone(), Attached::default());
        let repo = match allowed {
            Ok((Some(repo), _)) => repo,
            Ok((None, worktree)) => {
                let worktree = worktree.expect("sin repositorio hay worktree");
                if files.is_empty() {
                    let session = self.add_session(worktree, engine, mode, text, attached);
                    return respond.send(Ok(Reply::Created { run: session.into() }));
                }
                let project = self.worktrees.get(worktree).map(|w| w.path.clone());
                spawn_local(async move {
                    let result = guard(attach(files, project, store)).await;
                    let result = result.map(|attached| (Opening::Inside(worktree), attached));
                    let msg = SessionMsg::Opened { respond, engine, mode, text, result };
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
                let repo = files::real(&repo).because(Problem::CannotOpenRepository)?;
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
            let msg = SessionMsg::Opened { respond, engine, mode, text, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn can_open(
        &self,
        engine: &Tool,
        mode: PermissionMode,
        text: &str,
        files: usize,
    ) -> Result<()> {
        check_message(text, files)?;
        self.check_mode(engine.backend, mode)?;
        self.room_for_agent(mode.uses_sandbox())?;
        self.room_for_session(mode.uses_sandbox())?;
        engine.check().map_err(Problem::Spec)?;
        if !stardust_runtime::session::supports(engine.backend) {
            bail!(Problem::NoSessions { tool: engine.backend });
        }
        Ok(())
    }

    fn room_for_session(&self, uses_sandbox: bool) -> Result<()> {
        if uses_sandbox {
            ensure!(self.backend.isolates(), Problem::NoIsolation);
        }
        let active = self.sessions.chats.values().filter(|c| !c.record.run.archived());
        if active.count() >= MAX_SESSIONS {
            bail!(Problem::TooManySessions);
        }
        Ok(())
    }

    pub(super) fn room_for_agent(&self, uses_sandbox: bool) -> Result<()> {
        if uses_sandbox {
            ensure!(self.backend.isolates(), Problem::NoIsolation);
        }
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
            SessionMsg::Opened { respond, engine, mode, text, result } => {
                let opened = result.and_then(|(from, attached)| {
                    let repo = match &from {
                        Opening::Apart((repo, ..)) | Opening::InPlace(repo, _) => repo.clone(),
                        Opening::Inside(worktree) => self.worktree(*worktree)?.repo.clone(),
                    };
                    let mode = self.starting_mode(mode, &repo, &[engine.backend]);
                    let resolved = self.permission_mode_of(mode, &repo);
                    self.can_open(&engine, resolved, &text, attached.files().len())?;
                    let worktree = match from {
                        Opening::Apart(from) => self.add_worktree(from),
                        Opening::InPlace(repo, folder) => self.use_checkout(repo, folder),
                        Opening::Inside(worktree) => {
                            self.worktree(worktree)?.can_enter()?;
                            worktree
                        }
                    };
                    Ok(self.add_session(worktree, engine, mode, text, attached))
                });
                let reply = opened.map(|session| Reply::Created { run: session.into() });
                respond.send(reply.map_err(failure));
            }
            SessionMsg::Attached { respond, session, text, result } => {
                let said = result.and_then(|attached| self.hear_person(session, text, attached));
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
            Ok(self.chat(id)?.record.worktree())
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

    pub(super) fn attachments_of(&self, id: SessionId) -> PathBuf {
        self.attachments().join(id.0.to_string())
    }

    fn add_session(
        &mut self,
        worktree: WorktreeId,
        engine: Tool,
        mode: Option<PermissionMode>,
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
        let repo = self.worktrees.get(worktree).map(|w| w.repo.clone()).unwrap_or_default();
        let resolved = self.permission_mode_of(mode, &repo);
        let mut record = SessionRecord::new(id, title.clone(), worktree, engine, now_ms());
        record.mode_override = mode;
        record.set_mode(resolved);
        let chat = Chat::new(record);
        self.sessions.chats.insert(id, chat);
        self.event(id, EventKind::Spawn, Notice::SessionOpened { title });
        if let Err(e) = self.say(id, text, attached) {
            let failure = shown(&failure(e));
            self.tell(id, |talk| vec![talk.adding(Content::Problem { failure })]);
            self.flush(id);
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
        let record = &self.chat(id)?.record;
        record.idle()?;
        let (worktree, archived, mode_override, backend_tool) = (
            record.worktree(),
            record.run.archived(),
            record.mode_override,
            record.engine().backend,
        );
        self.find_folder(worktree);
        let place = self.worktree(worktree)?;
        place.can_enter()?;
        let repo = place.repo.clone();
        let ready = place.ready;
        let mode = self.permission_mode_of(mode_override, &repo);
        self.check_mode(backend_tool, mode)?;
        if archived {
            self.room_for_session(mode.uses_sandbox())?;
        }
        attached.move_into(&self.attachments_of(id))?;
        let files = attached.files().to_vec();
        let message = Message { text: text.clone(), files: files.clone() };
        let chat = self.chat(id)?;
        chat.record.set_mode(mode);
        let running = chat.live.is_some();
        let same_mode = chat.live.as_ref().is_some_and(|l| l.mode == mode);
        let messages =
            [Input::Engine(chat.record.engine().clone()), Input::Message(message.clone())];
        let send = |live: &Live| messages.into_iter().all(|m| live.input.try_send(m).is_ok());
        let sent = ready && same_mode && chat.live.as_ref().is_some_and(send);
        if running && same_mode && !sent {
            bail!(Problem::AgentClosing);
        }
        if running
            && !same_mode
            && let Some(old) = chat.live.take()
        {
            old.cancel.cancel();
        }
        if !sent {
            self.room_for_agent(mode.uses_sandbox())?;
        }
        let entry = self.worktree(worktree)?.enter(id)?;
        self.worktree_changed(worktree);
        if !sent {
            self.start_agent(id, message, entry, mode);
        }
        let chat = self.chat(id)?;
        chat.record.start(now_ms());
        chat.stopping = false;
        chat.using = chat.record.engine().clone();
        chat.turn = Spent::default();
        attached.keep();
        self.tell(id, |talk| vec![talk.starting(now_ms())]);
        self.tell(id, |talk| vec![talk.adding(Content::Person { text: reveal(&text), files })]);
        self.flush(id);
        Ok(())
    }

    fn start_agent(
        &mut self,
        id: SessionId,
        message: Message,
        entry: WorktreeEntry,
        mode: PermissionMode,
    ) {
        self.sessions.next_run += 1;
        let run = self.sessions.next_run;
        let limits = self.config.limits;
        let (state, attachments) = (self.session_state(id), self.attachments_of(id));
        let worktree = self.sessions.chats[&id].record.worktree();
        let worktree = self.worktrees.get(worktree).expect("acaba de entrar en él").clone();
        let cancel = CancellationToken::new();
        let (decide, setup_perm, setup) = match self.setup(id, &worktree, &entry, mode, &cancel) {
            Some((d, p, s)) => (Some(d), p, Some(s)),
            None => (None, None, None),
        };
        let trees = self.trees_of(&worktree);
        let backend = self.sessions.chats[&id].record.engine().backend;
        let known = self.commands.iter().find(|c| c.backend == backend && c.repo == worktree.repo);
        let commands = known.map(|c| c.commands.clone());
        let chat = self.sessions.chats.get_mut(&id).expect("quien llama la ha encontrado");
        let history = session::history(chat.record.transcript());
        let (input, inputs) = mpsc::channel(8);
        let engine = chat.record.engine().clone();
        let _ = input.try_send(Input::Engine(engine.clone()));
        let _ = input.try_send(Input::Message(message));
        let started_at = now_ms();
        chat.live = Some(Live {
            run,
            started_at,
            mode,
            input,
            cancel: cancel.clone(),
            setup: decide,
            setup_perm,
        });
        let request = SessionRequest {
            name: format!("sesion{}-{run}-{}", id.0, now_ms()),
            engine: chat.record.accepted.clone().unwrap_or(engine),
            mode,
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
            setup,
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { agent.run(&*backend, request, inputs, cancel).await };
            let result = guard(work).await;
            let msg = SessionMsg::Ended { session: id, run, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn setup(
        &mut self,
        id: SessionId,
        worktree: &Tree,
        entry: &WorktreeEntry,
        mode: PermissionMode,
        cancel: &CancellationToken,
    ) -> Option<(mpsc::Sender<Decision>, Option<mpsc::Sender<PermissionDecision>>, Setup)> {
        let needed = *entry == WorktreeEntry::Create || worktree.unprepared;
        let command = self.command_of(&worktree.repo, TaskKind::Setup).filter(|_| needed);
        if let Ok(found) = self.worktree(worktree.id)
            && found.unprepared != command.is_some()
        {
            found.unprepared = command.is_some();
            self.worktree_changed(worktree.id);
        }
        let place = (None, cancel.clone());
        let (run, request) = self.new_task((id, TaskKind::Setup), command?, worktree, place);
        let (decide, decisions) = mpsc::channel(1);
        let (perm_tx, perm_rx) = if mode == PermissionMode::Ask {
            let (tx, rx) = mpsc::channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        Some((decide, perm_tx, Setup { run, request, decisions, perm: perm_rx }))
    }

    pub(super) fn prepare_again(
        &mut self,
        id: SessionId,
        command: String,
        worktree: &Tree,
    ) -> Result<()> {
        let (decide, cancel) = self.deciding(id)?;
        let place = (None, cancel);
        let (run, request) = self.new_task((id, TaskKind::Setup), command, worktree, place);
        let _ = decide.try_send(Decision::Retry(run, request));
        Ok(())
    }

    pub(super) fn skip_setup(&mut self, id: SessionId) -> Result<()> {
        let (decide, _) = self.deciding(id)?;
        let worktree = self.chat(id)?.record.worktree();
        self.prepared(id, worktree);
        self.setup_waits(id, false);
        let _ = decide.try_send(Decision::Skip);
        Ok(())
    }

    fn deciding(&mut self, id: SessionId) -> Result<(mpsc::Sender<Decision>, CancellationToken)> {
        ensure!(self.tasks.waits(id), Problem::NothingToPrepare);
        let live = self.chat(id)?.live.as_ref();
        let decide = live.and_then(|live| Some((live.setup.clone()?, live.cancel.clone())));
        decide.because(Problem::NothingToPrepare)
    }

    pub(super) fn prepared(&mut self, id: SessionId, worktree: WorktreeId) {
        if let Some(live) = self.sessions.chats.get_mut(&id).and_then(|c| c.live.as_mut()) {
            live.setup = None;
        }
        if let Ok(found) = self.worktree(worktree) {
            found.unprepared = false;
            self.worktree_changed(worktree);
        }
    }

    fn session_state(&self, id: SessionId) -> PathBuf {
        self.config.data_dir.join("sesiones").join(id.0.to_string())
    }

    pub(super) fn interrupt(&mut self, id: SessionId) -> Result<()> {
        let chat = self.chat(id)?;
        if chat.record.idle().is_ok() {
            bail!(Problem::NotWorking);
        }
        let live = chat.live.as_ref().because(Problem::AgentStarting)?;
        let preparing = live.setup.is_some();
        if chat.stopping || preparing || live.input.try_send(Input::Interrupt).is_err() {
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
        let mut said = String::new();
        for event in events {
            if let SessionEvent::Text(text) = event {
                said.push_str(&text);
                continue;
            }
            if !said.is_empty() {
                let text = std::mem::take(&mut said);
                self.tell(id, |talk| talk.saying(&text));
            }
            self.happened(id, event);
        }
        self.tell(id, |talk| talk.saying(&said));
        self.flush(id);
    }

    fn happened(&mut self, id: SessionId, event: SessionEvent) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        match event {
            SessionEvent::Subagent { id: subagent, event } => {
                if let Some(subagent) = chat.names.find(&subagent) {
                    self.heard_inside(id, &subagent, *event);
                }
            }
            SessionEvent::Started { id: resume } => {
                chat.record.resume = Some(resume);
                self.sessions.unsaved.insert(id);
                self.urgent = true;
            }
            SessionEvent::Relayed => {
                chat.record.resume = None;
                self.sessions.unsaved.insert(id);
                self.tell(id, |talk| vec![talk.adding(note(Notice::AgentReplaced))]);
            }
            SessionEvent::Refused { refused, kept } => {
                chat.refuse(&refused, kept.clone());
                self.session_changed(id);
                let notice = Notice::ModelRefused { refused, kept };
                self.tell(id, |talk| vec![talk.adding(note(notice))]);
            }
            SessionEvent::Model(model) => {
                if chat.record.runs_on(clip(&visible_line(&model), 100)) {
                    self.session_changed(id);
                }
            }
            SessionEvent::Commands(commands) => self.offers(id, commands),
            SessionEvent::Step { id: step, tool, detail } => {
                let write = chat.record.transcript().calling(&step, call(tool, detail));
                chat.names.keep(&step, &write);
                self.tell(id, |_| vec![write]);
            }
            SessionEvent::StepEnded { id: step, failed } => {
                let Some(step) = chat.names.find(&step) else { return };
                self.subagent_ended(id, &step, failed);
                let end = ToolEnd::new(Some(now_ms()), failed);
                self.tell(id, |talk| talk.ending(&step, end).into_iter().collect());
            }
            SessionEvent::PermissionRequest { id: perm_id, tool, detail, allow_session } => {
                self.subscribers.retain(Outbox::is_open);
                if self.subscribers.is_empty() {
                    if perm_id == SETUP_PERM_ID {
                        if let Some(tx) = chat.live.as_mut().and_then(|l| l.setup_perm.take()) {
                            let _ = tx.try_send(PermissionDecision::Deny);
                        }
                    } else if let Some(live) = &chat.live {
                        let _ = live.input.try_send(Input::Decide {
                            id: perm_id,
                            decision: PermissionDecision::Deny,
                        });
                    }
                    return;
                }
                chat.perm_seq += 1;
                let need_id: Id = format!("perm-{}", chat.perm_seq)
                    .try_into()
                    .expect("permission need id is ascii");
                let need = Need {
                    id: need_id.clone(),
                    at: now_ms(),
                    ask: Ask::Permission {
                        tool: clip(&visible_line(&tool), 100),
                        detail: clip(&reveal(&detail), 2000),
                        allow_session,
                    },
                    settled: false,
                };
                chat.record.apply(Report::Need { step: Id::chat(), attempt: 1, need });
                chat.pending_perms.push((need_id, perm_id));
                self.session_changed(id);
            }
            SessionEvent::PermissionSettled { id: perm_id } => {
                if let Some(pos) = chat.pending_perms.iter().position(|(_, p)| p == &perm_id) {
                    let (need_id, _) = chat.pending_perms.remove(pos);
                    chat.record.apply(Report::Settled {
                        step: Id::chat(),
                        attempt: 1,
                        need: need_id,
                    });
                    self.session_changed(id);
                }
            }
            SessionEvent::TurnEnded { spent, error } => {
                chat.turn += spent;
                chat.record.spend(spent);
                if error.is_none() {
                    chat.accept();
                }
                self.end_turn(id, error);
            }
            SessionEvent::Text(_) | SessionEvent::Usage(_) | SessionEvent::Asked(_) => {}
        }
    }

    fn offers(&mut self, id: SessionId, commands: Vec<AgentCommand>) {
        let record = &self.sessions.chats[&id].record;
        let backend = record.engine().backend;
        let Some(worktree) = self.worktrees.get(record.worktree()) else { return };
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

    pub(super) fn decide_session(
        &mut self,
        id: SessionId,
        need: &Id,
        decision: PermissionDecision,
    ) -> Result<()> {
        let chat = self.chat(id)?;
        let pos = chat
            .pending_perms
            .iter()
            .position(|(n, _)| n == need)
            .because(Problem::Refused(Refused::NotWaiting))?;
        let (need_id, perm_id) = chat.pending_perms.remove(pos);
        chat.record.apply(Report::Settled { step: Id::chat(), attempt: 1, need: need_id });
        if perm_id == SETUP_PERM_ID {
            if let Some(tx) = chat.live.as_mut().and_then(|l| l.setup_perm.take()) {
                let _ = tx.try_send(decision);
            }
        } else if let Some(live) = &chat.live {
            let _ = live.input.try_send(Input::Decide { id: perm_id, decision });
        }
        self.session_changed(id);
        Ok(())
    }

    pub(super) fn deny_all_session_permissions(&mut self) {
        let ids: Vec<SessionId> = self
            .sessions
            .chats
            .iter()
            .filter(|(_, c)| !c.pending_perms.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(chat) = self.sessions.chats.get_mut(&id) else { continue };
            let drained = std::mem::take(&mut chat.pending_perms);
            for (need_id, perm_id) in drained {
                chat.record.apply(Report::Settled { step: Id::chat(), attempt: 1, need: need_id });
                if perm_id == SETUP_PERM_ID {
                    if let Some(tx) = chat.live.as_mut().and_then(|l| l.setup_perm.take()) {
                        let _ = tx.try_send(PermissionDecision::Deny);
                    }
                } else if let Some(live) = &chat.live {
                    let _ = live.input.try_send(Input::Decide {
                        id: perm_id,
                        decision: PermissionDecision::Deny,
                    });
                }
            }
            self.session_changed(id);
        }
    }

    pub(super) fn refresh_session_modes(&mut self, repo_filter: Option<&Path>) {
        let targets: Vec<(SessionId, PermissionMode)> = self
            .sessions
            .chats
            .iter()
            .filter(|(_, c)| c.record.mode_override.is_none() && c.record.idle().is_ok())
            .filter_map(|(&id, c)| {
                let repo = &self.worktrees.get(c.record.worktree())?.repo;
                if repo_filter.is_some_and(|r| r != repo) {
                    return None;
                }
                let mode = self.permission_mode_of(None, repo);
                (c.record.run.mode() != mode).then_some((id, mode))
            })
            .collect();
        for (id, mode) in targets {
            if let Some(chat) = self.sessions.chats.get_mut(&id)
                && chat.record.set_mode(mode)
            {
                self.session_changed(id);
            }
        }
    }

    pub(super) fn sessions_leave_sandbox(&mut self) {
        let sessions: Vec<_> = self.sessions.chats.keys().copied().collect();
        for id in sessions {
            let Some(chat) = self.sessions.chats.get_mut(&id) else { continue };
            let own = chat.record.mode_override == Some(PermissionMode::Sandbox);
            if own {
                chat.record.mode_override = Some(PermissionMode::Ask);
            }
            let (chosen, worktree) = (chat.record.mode_override, chat.record.worktree());
            let repo = self.worktrees.get(worktree).map(|w| w.repo.clone()).unwrap_or_default();
            let mode = self.permission_mode_of(chosen, &repo);
            if let Some(chat) = self.sessions.chats.get_mut(&id)
                && (chat.record.set_mode(mode) || own)
            {
                self.session_changed(id);
            }
            if own {
                self.left_sandbox(id, stardust_core::Scope::Session);
            }
        }
    }

    pub(super) fn set_session_mode(
        &mut self,
        id: SessionId,
        mode: Option<PermissionMode>,
    ) -> Result<()> {
        let record = &self.chat(id)?.record;
        record.idle()?;
        let (worktree, backend) = (record.worktree(), record.engine().backend);
        let repo = self.worktree(worktree)?.repo.clone();
        self.admits(mode)?;
        let resolved = self.permission_mode_of(mode, &repo);
        self.check_mode(backend, resolved)?;
        let chat = self.chat(id)?;
        chat.record.mode_override = mode;
        chat.record.set_mode(resolved);
        if chat.live.as_ref().is_some_and(|l| l.mode != resolved)
            && let Some(live) = chat.live.take()
        {
            live.cancel.cancel();
        }
        self.session_changed(id);
        Ok(())
    }

    fn end_turn(&mut self, id: SessionId, error: Option<Failure>) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        if !chat.pending_perms.is_empty() {
            for (need_id, _) in chat.pending_perms.drain(..) {
                chat.record.apply(Report::Settled { step: Id::chat(), attempt: 1, need: need_id });
            }
        }
        if chat.record.idle().is_ok() || chat.ending.is_some() {
            return;
        }
        let stopped = std::mem::take(&mut chat.stopping);
        let (outcome, entry) = match &error {
            _ if stopped => (Outcome::Stopped, Some(note(Notice::TurnStopped))),
            Some(e) => (Outcome::after(e), Some(Content::Problem { failure: shown(e) })),
            None => (Outcome::Done, None),
        };
        chat.ending = Some(outcome);
        let unfinished = if stopped { outcome } else { Outcome::Failed };
        let worktree = chat.record.worktree();
        self.tell(id, |talk| talk.stopping(now_ms()));
        self.tell(id, |talk| entry.map(|entry| talk.adding(entry)).into_iter().collect());
        self.flush(id);
        self.close_subagents(id, unfinished);
        if !self.leave_worktree(worktree, id) {
            self.finish_turn(id);
        }
    }

    fn finish_turn(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        let Some(outcome) = chat.ending.take() else { return };
        let cost_usd = chat.turn.cost_usd;
        self.tell(id, |talk| talk.finishing(outcome, cost_usd, now_ms()).into_iter().collect());
        self.turn_over(id, outcome);
        self.flush(id);
        match outcome {
            Outcome::Failed => self.event(id, EventKind::Fault, Notice::TurnFailed),
            Outcome::Limit => self.event(id, EventKind::Fault, Notice::LimitReached),
            _ => {}
        }
        self.urgent = true;
        if self.sessions.chats[&id].closing.is_some() {
            self.close_now(id);
        }
    }

    fn sessions_in(&self, worktree: WorktreeId) -> Vec<SessionId> {
        let here = |c: &&Chat| c.record.worktree() == worktree;
        self.sessions.chats.values().filter(here).map(|c| c.record.id).collect()
    }

    pub(super) fn finish_turns_in(&mut self, worktree: WorktreeId, problem: Option<Failure>) {
        for id in self.sessions_in(worktree) {
            if self.sessions.chats[&id].ending.is_none() {
                continue;
            }
            if let Some(failure) = problem.clone() {
                self.tell(id, |talk| vec![talk.adding(Content::Problem { failure })]);
                self.pause_queue(id, Pause::Failed);
            }
            self.finish_turn(id);
        }
    }

    pub(super) fn tell_sessions_in(&mut self, worktree: WorktreeId, notice: &Notice) {
        for id in self.sessions_in(worktree) {
            self.tell(id, |talk| vec![talk.adding(note(notice.clone()))]);
            self.flush(id);
        }
    }

    pub(super) fn cancel_agents_in(&self, worktree: WorktreeId) -> bool {
        let here = self.sessions.chats.values().filter(|c| c.record.worktree() == worktree);
        let live = here.filter_map(|c| c.live.as_ref());
        live.map(|l| l.cancel.cancel()).count() > 0
    }

    fn agent_ended(&mut self, id: SessionId, run: u32, result: Result<()>) {
        if !self.is_live(id, run) {
            return;
        }
        let chat = self.sessions.chats.get_mut(&id).expect("está viva");
        chat.live = None;
        let (closing, worktree) = (chat.closing.is_some(), chat.record.worktree());
        let error = match result {
            Ok(()) => Problem::AgentClosed.into(),
            Err(e) => failure(e),
        };
        self.setup_over(id);
        self.end_turn(id, Some(error));
        self.advance(id);
        if closing {
            self.close_now(id);
        }
        if self.worktrees.is_retiring(worktree) {
            self.retire_now(worktree);
        }
    }

    fn tell(&mut self, id: SessionId, say: impl FnOnce(&Transcript) -> Vec<Write>) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        for write in say(chat.record.transcript()) {
            let applied = chat.record.write(write);
            chat.changed |= applied.outline;
            chat.fresh.extend(applied.writes.into_iter().map(|written| written.write));
        }
    }

    fn flush(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        let fresh = std::mem::take(&mut chat.fresh);
        if fresh.is_empty() {
            return;
        }
        let text =
            |write: &Write| matches!(write, Write::Entry { change: Change::Text { .. }, .. });
        chat.changed |= !fresh.iter().all(text) && chat.record.follow_subagents(now_ms());
        let changed = std::mem::take(&mut chat.changed);
        self.send_writes(id.into(), &Id::chat(), 1, fresh);
        if changed {
            self.session_changed(id);
        }
        self.sessions.unsaved.insert(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
    }

    fn session_changed(&mut self, id: SessionId) {
        let Some(chat) = self.sessions.chats.get(&id) else { return };
        let run = chat.record.run.outline();
        self.broadcast(|| ServerMessage::Run(run.into()));
        self.sessions.unsaved.insert(id);
        self.urgent = true;
    }

    pub(super) fn set_engine(&mut self, id: SessionId, engine: Tool) -> Result<()> {
        engine.check().map_err(Problem::Spec)?;
        let chat = self.chat(id)?;
        let now = chat.record.engine();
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
        self.chat(id)?.record.apply(Report::Title { title: new });
        self.session_changed(id);
        Ok(())
    }

    pub(super) fn archive_session(&mut self, id: SessionId, archived: bool) -> Result<()> {
        let kept = self.sessions.chats.values().filter(|c| c.record.run.archived()).count();
        if archived && kept >= MAX_ARCHIVED {
            bail!(Problem::TooManyArchived);
        }
        if !archived {
            let (wt, mode_override) = {
                let record = &self.chat(id)?.record;
                (record.worktree(), record.mode_override)
            };
            let repo = self.worktree(wt)?.repo.clone();
            let mode = self.permission_mode_of(mode_override, &repo);
            self.room_for_session(mode.uses_sandbox())?;
        }
        let chat = self.chat(id)?;
        chat.record.idle()?;
        ensure!(!chat.record.queue.is_going(), Problem::StillWorking);
        chat.record.archive(archived);
        if archived && let Some(live) = &chat.live {
            live.cancel.cancel();
        }
        if archived {
            self.stop_tasks_of(id);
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
        self.stop_tasks_of(id);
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
        self.forget_tasks(id);
        self.broadcast(|| ServerMessage::RunRemoved { run: id.into() });
        let title = chat.record.run.title().to_owned();
        self.event(id, EventKind::System, Notice::ConversationDeleted { title });
        for respond in chat.closing.unwrap_or_default() {
            respond.send(Ok(Reply::Done));
        }
        self.tidy(chat.record.worktree());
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
    setup: Option<Setup>,
}

const SETUP_PERM_ID: &str = "setup-perm";

impl Agent {
    async fn prepare<B: Backend>(
        &self,
        backend: &B,
        Setup { mut run, mut request, mut decisions, mut perm }: Setup,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let (session, kind) = (self.session, TaskKind::Setup);
        if let Some(mut perm_rx) = perm.take() {
            let req = SessionEvent::PermissionRequest {
                id: SETUP_PERM_ID.into(),
                tool: "Setup".into(),
                detail: clip(&request.command, 2000),
                allow_session: false,
            };
            self.tell(SessionMsg::Events { session, run: self.run, events: vec![req] }).await;
            let choice = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                () = tokio::time::sleep(PERMISSION_WAIT) => None,
                got = perm_rx.recv() => got,
            };
            let settled = SessionEvent::PermissionSettled { id: SETUP_PERM_ID.into() };
            self.tell(SessionMsg::Events { session, run: self.run, events: vec![settled] }).await;
            if cancel.is_cancelled() {
                bail!(Problem::Cancelled);
            }
            match choice {
                Some(PermissionDecision::AllowOnce | PermissionDecision::AllowSession) => {}
                Some(PermissionDecision::Deny) => bail!(Problem::PermissionDenied),
                None => bail!(Problem::PermissionTimedOut),
            }
        }
        loop {
            let who = (session, kind, run);
            let result = perform(backend, request, who, self.tx.clone(), cancel.clone()).await;
            let ready = matches!(result, Ok(Some(0)));
            let ended = TaskMsg::Ended { session, kind, run, result };
            let _ = self.tx.send(Msg::Task(ended)).await;
            if ready && !cancel.is_cancelled() {
                return Ok(());
            }
            let decision = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                decision = decisions.recv() => decision,
            };
            match decision {
                Some(Decision::Retry(next, again)) => (run, request) = (next, again),
                Some(Decision::Skip) => return Ok(()),
                None => bail!(Problem::Cancelled),
            }
        }
    }

    async fn tell(&self, msg: SessionMsg) {
        let _ = self.tx.send(Msg::Session(msg)).await;
    }

    async fn run<B: Backend>(
        mut self,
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
        if let Some(setup) = self.setup.take() {
            self.prepare(backend, setup, &cancel).await?;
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
