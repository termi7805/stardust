//! Sesiones: conversaciones con un agente que sigue vivo entre mensajes.
//!
//! El agente arranca con el primer mensaje. Si muere, por un fallo o al reiniciar el daemon, el
//! siguiente mensaje reanuda su conversación. Si no se puede, otro agente recibe lo hablado.

use stardust_core::{
    Conversation, DiffStat, Engine as Tool, Entry, Place, Session, SessionId, SessionStatus,
    Update, split_text,
};
use stardust_runtime::{
    git::{OWN, Worktree},
    session::{Input, SessionEvent, SessionRequest},
};

use std::os::unix::fs::MetadataExt;

use super::{projects::open_repo, *};
use crate::{store::SessionRecord, text::visible};

const MAX_SESSIONS: usize = 100;
/// Tope del resumen que recibe un agente que toma el relevo.
const MAX_TRANSCRIPT_BYTES: usize = 48 * 1024;
/// Ritmo al que se reenvía lo que escribe el agente.
const FLUSH: Duration = Duration::from_millis(50);
/// Trozo de texto que va en un mensaje.
const MAX_BATCH_TEXT: usize = 128 * 1024;
const COMMIT_MESSAGE: &str = "Sesión de Stardust";

pub enum SessionMsg {
    /// Comprobado el repositorio de un `OpenSession`.
    Opened {
        respond: Responder,
        project: Option<ProjectId>,
        engine: Tool,
        text: String,
        result: Result<(PathBuf, String, String)>,
    },
    Prepared {
        session: SessionId,
    },
    Events {
        session: SessionId,
        run: u32,
        events: Vec<SessionEvent>,
    },
    /// Guardado lo que ha cambiado el último turno: la nueva punta y su diferencia con la base.
    Saved {
        session: SessionId,
        result: Result<(String, DiffStat)>,
    },
    /// No queda ningún proceso del agente.
    Ended {
        session: SessionId,
        run: u32,
        result: Result<()>,
    },
    Delivered {
        session: SessionId,
        respond: Responder,
        delivery: Delivery,
        result: Result<Shipped>,
    },
    Removed {
        session: SessionId,
        result: Result<()>,
    },
}

pub struct Shipped {
    what: String,
    worktree: AfterDelivery,
}

enum AfterDelivery {
    /// El pull request sigue abierto: la base no cambia.
    Same,
    /// Ya está en lo fusionado, y la sesión sigue desde ahí.
    Moved,
    /// Es otro directorio, o ninguno: el agente en marcha ya no lo ve.
    Replaced { ready: bool },
}

/// Agente en marcha.
struct Live {
    run: u32,
    started_at: u64,
    input: mpsc::Sender<Input>,
    cancel: CancellationToken,
}

struct Chat {
    record: SessionRecord,
    live: Option<Live>,
    /// La persona ha pedido parar: el error con que acaba el turno no es un fallo.
    stopping: bool,
    /// Guardando los cambios de un turno. Hasta que acaba, la sesión sigue ocupada.
    saving: bool,
    /// Coste de los agentes anteriores: cada uno cuenta solo el suyo.
    past_cost_usd: f64,
    /// Quién espera a que se cierre.
    closing: Option<Vec<Responder>>,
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
            if record.session.status != SessionStatus::Waiting {
                record.session.status = SessionStatus::Waiting;
                record.conversation.apply(Update::StepsStopped);
                let text = "Stardust se cerró a mitad. Escribe para seguir donde estaba.".into();
                record.conversation.apply(Update::Add { entry: Entry::Problem { text } });
                sessions.unsaved.insert(id);
            }
            record.conversation.refit();
            let past_cost_usd = record.session.cost_usd;
            let chat = Chat {
                record,
                live: None,
                stopping: false,
                saving: false,
                past_cost_usd,
                closing: None,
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

    pub fn cancel_all(&self) {
        self.chats.values().filter_map(|c| c.live.as_ref()).for_each(|l| l.cancel.cancel());
    }

    /// Agentes recién lanzados, cuya memoria aún no se nota en la del equipo.
    pub fn warming(&self, now: u64) -> u64 {
        let live = self.chats.values().filter_map(|c| c.live.as_ref());
        live.filter(|l| l.started_at + WARMUP_MS > now).count() as u64
    }

    /// Hay algo que no se debe dejar a medias al apagar.
    pub fn busy(&self) -> bool {
        self.chats.values().any(|c| {
            c.live.is_some()
                || c.closing.is_some()
                || c.record.session.status != SessionStatus::Waiting
        })
    }
}

impl Chat {
    fn session(&mut self) -> &mut Session {
        &mut self.record.session
    }
}

fn session_target(session: &Session) -> Target {
    Target { repo: session.repo.clone(), base: session.base_branch.clone() }
}

fn session_branch(id: SessionId) -> String {
    format!("{OWN}sesion-{}", id.0)
}

/// Reparte los cambios en mensajes que caben en el protocolo.
fn batches(updates: Vec<Update>) -> Vec<Vec<Update>> {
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
            // Los demás ya llegan acotados.
            update => add(update, MAX_TEXT_BYTES),
        }
    }
    all
}

/// La primera línea del primer mensaje, corta.
fn title(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    let line = visible_line(line);
    match line.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

fn check_message(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES {
        bail!("el mensaje debe tener entre 1 y {MAX_PROMPT_BYTES} bytes");
    }
    Ok(())
}

impl<B: Backend> Engine<B> {
    pub(super) fn open_session(
        &self,
        respond: Responder,
        (place, base): (Place, Option<String>),
        engine: Tool,
        text: String,
    ) {
        let room = || self.not_paused().and_then(|()| self.room_for_agent());
        let allowed = check_message(&text).and_then(|()| room()).and_then(|()| {
            if self.sessions.chats.len() >= MAX_SESSIONS {
                bail!("hay demasiadas sesiones abiertas: cierra alguna");
            }
            if !engine.valid() {
                bail!("modelo no válido");
            }
            if !stardust_runtime::session::supports(engine.backend) {
                bail!("las sesiones con {} aún no están disponibles", engine.backend.label());
            }
            self.repo_of(place)
        });
        let (project, repo) = match allowed {
            Ok(place) => place,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { open_repo(&*backend, &repo, base).await };
            let result = guard(limited(READ_LIMIT, "abrir el repositorio", work)).await;
            let msg = SessionMsg::Opened { respond, project, engine, text, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn not_paused(&self) -> Result<()> {
        if !self.running {
            bail!("Stardust está en pausa: reanúdalo en la barra superior para enviar");
        }
        Ok(())
    }

    fn room_for_agent(&self) -> Result<()> {
        let needed = self.config.reserve_mb + self.config.per_node_mb;
        let free = self.free_mb();
        if free < needed {
            bail!(
                "no hay memoria para otro agente: quedan {free} MB libres y hacen falta {needed}. \
                 Cierra alguna sesión u otro programa"
            );
        }
        Ok(())
    }

    fn chat(&mut self, id: SessionId) -> Result<&mut Chat> {
        self.sessions
            .chats
            .get_mut(&id)
            .filter(|c| c.closing.is_none())
            .with_context(|| format!("no existe la sesión {id}"))
    }

    pub(super) fn session_msg(&mut self, msg: SessionMsg) {
        match msg {
            SessionMsg::Opened { respond, project, engine, text, result } => {
                // Mientras se abría el repositorio pueden haberse lanzado otros o pausado.
                let opened = result.and_then(|from| {
                    self.not_paused()?;
                    self.room_for_agent()?;
                    Ok(self.opened(from, project, engine, text))
                });
                let reply = opened.map(|session| Reply::SessionOpened { session });
                respond.send(reply.map_err(|e| format!("{e:#}")));
            }
            SessionMsg::Prepared { session } => {
                if let Some(chat) = self.sessions.chats.get_mut(&session) {
                    chat.record.prepared = true;
                    self.sessions.unsaved.insert(session);
                    self.urgent = true;
                }
            }
            SessionMsg::Events { session, run, events } => self.heard(session, run, events),
            SessionMsg::Saved { session, result } => self.saved(session, result),
            SessionMsg::Ended { session, run, result } => self.agent_ended(session, run, result),
            SessionMsg::Delivered { session, respond, delivery, result } => {
                self.session_delivered(session, respond, delivery, result);
            }
            SessionMsg::Removed { session, result } => self.session_removed(session, result),
        }
    }

    fn opened(
        &mut self,
        (repo, base_branch, base): (PathBuf, String, String),
        project: Option<ProjectId>,
        engine: Tool,
        text: String,
    ) -> SessionId {
        // Si se perdió la base de datos, no reutiliza el número: borraría el trabajo de otra.
        while self.session_worktree(SessionId(self.sessions.next)).exists() {
            self.sessions.next += 1;
        }
        let id = SessionId(self.sessions.next);
        self.sessions.next += 1;
        let session = Session {
            id,
            title: title(&text),
            // Puede haberse quitado mientras se abría el repositorio.
            project: project.filter(|p| self.projects.contains_key(p)),
            repo,
            base_branch,
            branch: session_branch(id),
            worktree: self.session_worktree(id),
            engine,
            status: SessionStatus::Waiting,
            model: None,
            cost_usd: 0.,
            diff: DiffStat::default(),
            commit: None,
            delivered: None,
            created_at: now_ms(),
        };
        let conversation = Conversation::default();
        let record = SessionRecord {
            session,
            conversation,
            tip: base.clone(),
            base,
            prepared: false,
            resume: None,
        };
        let chat = Chat {
            record,
            live: None,
            stopping: false,
            saving: false,
            past_cost_usd: 0.,
            closing: None,
        };
        self.sessions.chats.insert(id, chat);
        if let Err(e) = self.say(id, text) {
            let text = clip(&visible(&format!("{e:#}")), MAX_TEXT_BYTES);
            self.told(id, vec![Update::Add { entry: Entry::Problem { text } }]);
            self.session_changed(id);
        }
        id
    }

    pub(super) fn say(&mut self, id: SessionId, text: String) -> Result<()> {
        check_message(&text)?;
        self.not_paused()?;
        let chat = self.chat(id)?;
        match chat.record.session.status {
            SessionStatus::Waiting => {}
            SessionStatus::Working => bail!("el agente aún está trabajando"),
            SessionStatus::Delivering => bail!("se están entregando los cambios"),
        }
        // Un agente recién muerto aún puede figurar como vivo: entonces se arranca otro.
        let sent = chat
            .live
            .as_ref()
            .is_some_and(|live| live.input.try_send(Input::Message(text.clone())).is_ok());
        if !sent {
            if self.chat(id)?.live.is_some() {
                bail!("el agente se está cerrando: inténtalo de nuevo en un momento");
            }
            self.room_for_agent()?;
            self.start_agent(id, &text);
        }
        let chat = self.chat(id)?;
        chat.session().status = SessionStatus::Working;
        chat.stopping = false;
        self.told(id, vec![Update::Add { entry: Entry::Person { text: visible(&text) } }]);
        self.session_changed(id);
        Ok(())
    }

    fn start_agent(&mut self, id: SessionId, text: &str) {
        self.sessions.next_run += 1;
        let run = self.sessions.next_run;
        let limits = self.config.limits;
        let (path, state) = (self.session_worktree(id), self.session_state(id));
        let chat = self.sessions.chats.get_mut(&id).expect("quien llama la ha encontrado");
        let history = chat.record.conversation.transcript(MAX_TRANSCRIPT_BYTES);
        let (input, inputs) = mpsc::channel(8);
        let _ = input.try_send(Input::Message(text.to_owned()));
        let cancel = CancellationToken::new();
        chat.live = Some(Live { run, started_at: now_ms(), input, cancel: cancel.clone() });
        chat.past_cost_usd = chat.record.session.cost_usd;
        let request = SessionRequest {
            // Con la hora, para no chocar con lo que dejara un daemon anterior.
            name: format!("sesion{}-{run}-{}", id.0, now_ms()),
            engine: chat.record.session.engine.clone(),
            repo: chat.record.session.repo.clone(),
            worktree: path.clone(),
            state,
            resume: chat.record.resume.clone(),
            history,
            limits,
        };
        let agent = Agent {
            session: id,
            run,
            target: session_target(&chat.record.session),
            worktree: Worktree { path, branch: session_branch(id), base: chat.record.base.clone() },
            prepared: chat.record.prepared,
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

    fn session_worktree(&self, id: SessionId) -> PathBuf {
        self.config.data_dir.join("worktrees").join(format!("sesion-{}", id.0))
    }

    /// Lo que guarda la herramienta para reanudar la conversación. Se borra al cerrar la sesión.
    fn session_state(&self, id: SessionId) -> PathBuf {
        self.config.data_dir.join("sesiones").join(id.0.to_string())
    }

    pub(super) fn interrupt(&mut self, id: SessionId) -> Result<()> {
        let chat = self.chat(id)?;
        if chat.record.session.status != SessionStatus::Working {
            bail!("el agente no está trabajando");
        }
        let live = chat.live.as_ref().context("el agente aún está arrancando")?;
        // Pedirlo otra vez es que no hace caso: se cierra, y el siguiente mensaje arranca otro.
        if chat.stopping || live.input.try_send(Input::Interrupt).is_err() {
            live.cancel.cancel();
        }
        chat.stopping = true;
        Ok(())
    }

    /// Si es el agente actual de la sesión; los avisos de uno anterior no cuentan.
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
                    let text = "No se ha podido recuperar la conversación del agente: sigue otro, \
                                que ha recibido lo hablado.";
                    Update::Add { entry: Entry::Note { text: text.into() } }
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
                // Pendiente de mostrarse: ver `Usage`.
                SessionEvent::Usage(_) => continue,
                SessionEvent::Text(text) => match updates.last_mut() {
                    Some(Update::Text { text: all }) => {
                        all.push_str(&text);
                        continue;
                    }
                    _ => Update::Text { text },
                },
                SessionEvent::Step { id, tool, detail } => {
                    Update::Add { entry: Entry::Step { id, tool, detail, failed: None } }
                }
                SessionEvent::StepEnded { id, failed } => Update::StepEnded { id, failed },
                SessionEvent::TurnEnded { cost_usd, error } => {
                    self.told(id, std::mem::take(&mut updates));
                    let chat = self.sessions.chats.get_mut(&id).expect("está viva");
                    let cost = chat.past_cost_usd + cost_usd;
                    chat.session().cost_usd = chat.session().cost_usd.max(cost);
                    self.end_turn(id, error);
                    continue;
                }
            };
            updates.push(update);
        }
        self.told(id, updates);
    }

    /// El agente ya no trabaja: guarda lo que haya cambiado antes de devolver el turno.
    fn end_turn(&mut self, id: SessionId, error: Option<String>) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        if chat.record.session.status != SessionStatus::Working || chat.saving {
            return;
        }
        chat.saving = true;
        let entry = match error {
            _ if std::mem::take(&mut chat.stopping) => {
                Some(Entry::Note { text: "Has parado aquí.".into() })
            }
            Some(e) => Some(Entry::Problem { text: clip(&visible(&e), MAX_TEXT_BYTES) }),
            None => None,
        };
        let SessionRecord { session, base, tip, prepared, .. } = &chat.record;
        let (target, base, tip, prepared) =
            (session_target(session), base.clone(), tip.clone(), *prepared);
        let mut updates = vec![Update::StepsStopped];
        updates.extend(entry.map(|entry| Update::Add { entry }));
        self.told(id, updates);

        let path = self.session_worktree(id);
        let (backend, tx, limit) = (self.backend.clone(), self.tx.clone(), self.config.git_limit);
        spawn_local(async move {
            let work = async move {
                if !prepared {
                    return Ok((tip, DiffStat::default()));
                }
                let worktree = Worktree { path, branch: session_branch(id), base: tip };
                let saved = backend.commit(&target, &worktree, COMMIT_MESSAGE).await?;
                let diff = backend.diff_stat(&target, &base, &saved.commit).await?;
                Ok((saved.commit, diff))
            };
            let result = guard(limited(limit, "guardar los cambios", work)).await;
            let _ = tx.send(Msg::Session(SessionMsg::Saved { session: id, result })).await;
        });
    }

    fn saved(&mut self, id: SessionId, result: Result<(String, DiffStat)>) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        chat.saving = false;
        let session = &mut chat.record.session;
        session.status = SessionStatus::Waiting;
        match result {
            Ok((tip, diff)) => {
                session.commit = (diff.files > 0).then(|| tip.clone());
                session.diff = diff;
                chat.record.tip = tip;
            }
            Err(e) => {
                let text = format!("No se han podido guardar los cambios de este turno: {e:#}");
                let text = clip(&visible(&text), MAX_TEXT_BYTES);
                self.told(id, vec![Update::Add { entry: Entry::Problem { text } }]);
            }
        }
        self.session_changed(id);
        if self.sessions.chats[&id].closing.is_some() {
            self.close_now(id);
        }
    }

    fn agent_ended(&mut self, id: SessionId, run: u32, result: Result<()>) {
        if !self.is_live(id, run) {
            return;
        }
        let chat = self.sessions.chats.get_mut(&id).expect("está viva");
        chat.live = None;
        if chat.closing.is_some() {
            return self.close_now(id);
        }
        // Si nadie lo esperaba, el siguiente mensaje arranca otro.
        let error = match result {
            Ok(()) => "El agente se ha cerrado a mitad.".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        self.end_turn(id, Some(error));
    }

    /// Aplica los cambios y los reenvía a quien esté mirando.
    fn told(&mut self, id: SessionId, updates: Vec<Update>) {
        if updates.is_empty() {
            return;
        }
        if !self.sessions.chats.contains_key(&id) {
            return;
        }
        for updates in batches(updates) {
            let chat = self.sessions.chats.get_mut(&id).expect("existe");
            // En los mismos trozos que los clientes, para que todos acaben con lo mismo.
            for update in &updates {
                chat.record.conversation.apply(update.clone());
            }
            self.broadcast(|| ServerMessage::Conversation { session: id, updates });
        }
        // Lo que dice puede no volver a repetirse: si el daemon muere, se pierde poco.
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

    /// Las guardadas antes de que la sesión dijera dónde trabaja.
    pub(super) fn place_sessions(&mut self) {
        for id in self.sessions.chats.keys().copied().collect::<Vec<_>>() {
            let worktree = self.session_worktree(id);
            let session = self.sessions.chats.get_mut(&id).expect("existe").session();
            (session.branch, session.worktree) = (session_branch(id), worktree);
        }
    }

    /// Las de proyectos que ya no existen pasan a ser independientes.
    pub(super) fn release_sessions(&mut self) {
        let orphan = |c: &&mut Chat| {
            c.record.session.project.is_some_and(|p| !self.projects.contains_key(&p))
        };
        let mut released = vec![];
        for chat in self.sessions.chats.values_mut().filter(orphan) {
            chat.session().project = None;
            released.push(chat.record.session.id);
        }
        released.into_iter().for_each(|id| self.session_changed(id));
    }

    pub(super) fn conversation(&mut self, id: SessionId) -> Result<Reply> {
        let conversation = self.chat(id)?.record.conversation.clone();
        Ok(Reply::Conversation { conversation })
    }

    pub(super) fn session_diff(&mut self, respond: Responder, id: SessionId) {
        let range = self.chat(id).and_then(|c| {
            let commit = c.record.session.commit.clone().context("la sesión no tiene cambios")?;
            Ok((session_target(&c.record.session), c.record.base.clone(), commit))
        });
        match range {
            Ok((target, base, commit)) => self.send_diff(respond, target, base, commit),
            Err(e) => respond.send(Err(format!("{e:#}"))),
        }
    }

    pub(super) fn deliver_session(
        &mut self,
        respond: Responder,
        id: SessionId,
        seen: &str,
        delivery: Delivery,
    ) {
        let shipment = self.chat(id).and_then(|c| {
            let Session { status, commit, title, .. } = &c.record.session;
            if *status != SessionStatus::Waiting {
                bail!("espera a que termine el agente");
            }
            let commit = commit.clone().context("la sesión no tiene cambios")?;
            if commit != seen {
                bail!("los cambios ya no son los que has visto: revísalos otra vez");
            }
            // Con el commit, para poder abrir otro si la sesión sigue después.
            let branch = format!("{}-{}", session_branch(id), commit.get(..8).unwrap_or(&commit));
            Ok(Shipment {
                target: session_target(&c.record.session),
                delivery,
                base: c.record.base.clone(),
                commit,
                branch,
                title: title.clone(),
                body: "Preparado por un agente en una sesión de Stardust y revisado por una \
                       persona.\n"
                    .into(),
            })
        });
        let shipment = match shipment {
            Ok(shipment) => shipment,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        self.sessions.chats.get_mut(&id).expect("existe").session().status =
            SessionStatus::Delivering;
        self.session_changed(id);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        let (limit, path) = (self.config.git_limit, self.session_worktree(id));
        spawn_local(async move {
            let work = async move {
                let target = shipment.target.clone();
                let what = ship(&*backend, shipment, limit).await?;
                if delivery == Delivery::PullRequest {
                    return Ok(Shipped { what, worktree: AfterDelivery::Same });
                }
                // Sigue desde lo fusionado: si no, los siguientes cambios incluirían estos.
                let place = |path: &Path| fs::metadata(path).ok().map(|m| (m.dev(), m.ino()));
                let before = place(&path);
                let branch = session_branch(id);
                let moved = backend.reuse(&target, &path, &branch, &what);
                let moved = limited(limit, "poner al día el worktree", moved).await;
                if let Err(e) = &moved {
                    eprintln!("stardustd: {id}: {e:#}");
                }
                let worktree = match moved {
                    Ok(_) if before.is_some() && before == place(&path) => AfterDelivery::Moved,
                    moved => AfterDelivery::Replaced { ready: moved.is_ok() },
                };
                Ok(Shipped { what, worktree })
            };
            let result = guard(work).await;
            let msg = SessionMsg::Delivered { session: id, respond, delivery, result };
            let _ = tx.send(Msg::Session(msg)).await;
        });
    }

    fn session_delivered(
        &mut self,
        id: SessionId,
        respond: Responder,
        delivery: Delivery,
        result: Result<Shipped>,
    ) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else { return };
        let session = chat.session();
        session.status = SessionStatus::Waiting;
        let reply = match result {
            Ok(Shipped { what, worktree }) => {
                let what = clip(&visible_line(&what), 500);
                let text = match delivery {
                    Delivery::Merge => format!("Cambios fusionados en {}.", session.base_branch),
                    Delivery::PullRequest => format!("Pull request abierto: {what}"),
                };
                session.delivered = Some(what.clone());
                if !matches!(worktree, AfterDelivery::Same) {
                    session.commit = None;
                    session.diff = DiffStat::default();
                    (chat.record.base, chat.record.tip) = (what.clone(), what);
                }
                if let AfterDelivery::Replaced { ready } = worktree {
                    chat.record.prepared = ready;
                    if let Some(live) = &chat.live {
                        live.cancel.cancel();
                    }
                }
                self.told(id, vec![Update::Add { entry: Entry::Note { text } }]);
                Ok(Reply::Done)
            }
            Err(e) => Err(clip(&format!("no se pudo entregar: {e:#}"), MAX_TEXT_BYTES)),
        };
        self.session_changed(id);
        respond.send(reply);
        // Se pidió cerrarla mientras tanto.
        if self.sessions.chats[&id].closing.is_some() {
            self.close_now(id);
        }
    }

    pub(super) fn close_session(&mut self, respond: Responder, id: SessionId) {
        let Some(chat) = self.sessions.chats.get_mut(&id) else {
            return respond.send(Err(format!("no existe la sesión {id}")));
        };
        if let Some(waiting) = &mut chat.closing {
            return waiting.push(respond);
        }
        chat.closing = Some(vec![respond]);
        if chat.record.session.status != SessionStatus::Delivering {
            self.close_now(id);
        }
    }

    /// Primero muere el agente y acaba de guardarse el turno; quien termine el último vuelve aquí.
    fn close_now(&mut self, id: SessionId) {
        let chat = &self.sessions.chats[&id];
        match &chat.live {
            Some(live) => live.cancel.cancel(),
            None if chat.saving => {}
            None => self.remove_session(id),
        }
    }

    fn remove_session(&self, id: SessionId) {
        let target = session_target(&self.sessions.chats[&id].record.session);
        let (path, state) = (self.session_worktree(id), self.session_state(id));
        let (backend, tx, limit) = (self.backend.clone(), self.tx.clone(), self.config.git_limit);
        spawn_local(async move {
            let work = async move {
                match fs::remove_dir_all(&state) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        eprintln!("stardustd: {id}: no se borra {}: {e}", state.display());
                    }
                    _ => {}
                }
                let branch = session_branch(id);
                let remove = backend.remove(&target, &path, &branch);
                limited(limit, "borrar el worktree", remove).await
            };
            let result = guard(work).await;
            let _ = tx.send(Msg::Session(SessionMsg::Removed { session: id, result })).await;
        });
    }

    fn session_removed(&mut self, id: SessionId, result: Result<()>) {
        let Some(chat) = self.sessions.chats.remove(&id) else { return };
        self.sessions.unsaved.remove(&id);
        self.sessions.removed.push(id);
        if let Err(e) = result {
            let path = self.session_worktree(id);
            let text = format!("{id} cerrada, pero queda sin borrar {}: {e:#}", path.display());
            eprintln!("stardustd: {text}");
            self.event(None, None, EventKind::Fault, &text);
        }
        self.broadcast(|| ServerMessage::SessionClosed { session: id });
        for respond in chat.closing.unwrap_or_default() {
            respond.send(Ok(Reply::Done));
        }
        self.urgent = true;
    }
}

/// Lo que necesita la tarea que acompaña a un agente.
struct Agent {
    session: SessionId,
    run: u32,
    target: Target,
    worktree: Worktree,
    prepared: bool,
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
        if !self.prepared {
            let Worktree { path, branch, base } = &self.worktree;
            let base = std::slice::from_ref(base);
            let prepare = backend.prepare(&self.target, path, branch, base);
            limited(self.git_limit, "preparar el worktree", prepare).await?;
            self.tell(SessionMsg::Prepared { session: self.session }).await;
        }
        let (events, mut heard) = mpsc::channel(256);
        let agent = backend.converse(request, inputs, events, cancel);
        let listen = async {
            while let Some(first) = heard.recv().await {
                let mut events = vec![first];
                // Lo que escribe llega a trozos: se agrupa para no repintar con cada palabra.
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
