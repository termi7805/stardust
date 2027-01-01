use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use relay::Relay;
pub use relay::history;

use anyhow::{Result, bail};
use serde_json::Value;
use stardust_core::{
    Attachment, Backend, Engine, Failure, PERMISSION_WAIT, PermissionDecision, PermissionMode,
    Problem, Spent, Usage, is_deceptive, protocol::AgentCommand,
};
use stardust_system::files;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

use crate::{
    accounts,
    engines::{self, Launch},
    problem::{Because, describe},
    run::Limits,
    sandbox::{Active, Quota, Runner, Stream, Tools},
    text::{self, Line, Lines},
};

mod antigravity;
mod claude;
pub(crate) mod codex;
pub(crate) mod opencode;
mod relay;
mod transcript;

const MAX_JSON_LINE: usize = 1024 * 1024;
const MAX_ERROR: usize = 2000;
const TOLD: &str = "stardust";
const MAX_COMMANDS: usize = 200;
const MAX_COMMAND_NAME: usize = 64;
const MAX_COMMAND_DESCRIPTION: usize = 200;
const OWED: &str = "contexto-pendiente";
const FOLLOW: Duration = Duration::from_millis(500);
const CLOSE_LIMIT: Duration = Duration::from_secs(5);
const MAX_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug)]
pub struct SessionRequest {
    pub name: String,
    pub engine: Engine,
    pub mode: PermissionMode,
    pub repo: PathBuf,
    pub worktree: PathBuf,
    pub trees: Option<PathBuf>,
    pub state: PathBuf,
    pub attachments: PathBuf,
    pub resume: Option<String>,
    pub history: String,
    pub commands: Option<Vec<AgentCommand>>,
    pub limits: Limits,
}

#[derive(Clone, Debug)]
pub enum Input {
    Engine(Engine),
    Message(Message),
    Decide { id: String, decision: PermissionDecision },
    Interrupt,
}

#[derive(Clone, Debug, Default)]
pub struct Message {
    pub text: String,
    pub files: Vec<Attachment>,
}

impl Message {
    pub fn whole(&self) -> String {
        with_paths(&self.text, self.files.iter())
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self { text: text.into(), files: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Started { id: String },
    Relayed,
    Refused { refused: Engine, kept: Engine },
    Model(String),
    Commands(Vec<AgentCommand>),
    Asked(String),
    Text(String),
    Step { id: String, tool: String, detail: String },
    StepEnded { id: String, failed: bool },
    PermissionRequest { id: String, tool: String, detail: String, allow_session: bool },
    PermissionSettled { id: String },
    Subagent { id: String, event: Box<SessionEvent> },
    Usage(Usage),
    TurnEnded { spent: Spent, error: Option<Failure> },
}

impl SessionEvent {
    fn inside(self, subagent: &str) -> Self {
        Self::Subagent { id: subagent.into(), event: Box::new(self) }
    }

    fn ends(&self) -> bool {
        matches!(self, Self::StepEnded { .. } | Self::TurnEnded { .. })
    }
}

#[derive(Default)]
struct Place {
    path: PathBuf,
    state: PathBuf,
    told: String,
    said: String,
    files: Vec<Attachment>,
}

trait Provider: Send {
    fn kept(&self) -> &'static [(&'static str, &'static str)];

    fn stays(&self, mode: PermissionMode) -> bool;

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        mode: PermissionMode,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch>;

    fn takes(&self, _file: &Attachment) -> bool {
        false
    }

    fn message(&mut self, text: &str, files: &[Attachment]) -> String;

    fn decide(&mut self, _id: &str, _decision: PermissionDecision) -> String {
        String::new()
    }

    fn deny_pending(&mut self) -> String {
        String::new()
    }

    fn knows_place(&self) -> bool {
        false
    }

    fn hidden(&self) -> &'static [&'static str] {
        &[]
    }

    fn is_command(&self, text: &str, known: Option<&[AgentCommand]>) -> bool {
        is_command(text, known, self.hidden())
    }

    fn answer(&self, _text: &str, _resuming: bool) -> Option<String> {
        None
    }

    fn interrupt(&mut self) -> Option<String> {
        None
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent>;

    fn told(&mut self, _told: &Value) -> Vec<SessionEvent> {
        vec![]
    }

    fn shows_subagents(&self) -> bool {
        false
    }

    fn following(&self) -> bool {
        false
    }

    fn follow(&mut self) -> Vec<SessionEvent> {
        vec![]
    }

    fn reply(&mut self) -> String {
        String::new()
    }

    fn busy(&self) -> bool {
        false
    }

    fn broken(&self) -> bool {
        false
    }

    fn lost(&self, error: &str) -> bool;

    fn start_limit(&self) -> Option<Duration> {
        None
    }

    fn moving(&self) -> bool {
        true
    }

    fn max_kept_mb(&self) -> u64 {
        512
    }
}

fn provider(backend: Backend) -> Box<dyn Provider> {
    match backend {
        Backend::Claude => Box::new(claude::Claude::default()),
        Backend::Codex => Box::new(codex::Codex::default()),
        Backend::Opencode => Box::new(opencode::Opencode::default()),
        Backend::Antigravity => Box::new(antigravity::Antigravity::default()),
    }
}

pub fn supports(backend: Backend) -> bool {
    match backend {
        Backend::Claude => claude::READY,
        Backend::Codex => codex::READY,
        Backend::Opencode => opencode::READY,
        Backend::Antigravity => antigravity::READY,
    }
}

pub fn shows_subagents(backend: Backend) -> bool {
    provider(backend).shows_subagents()
}

fn offered<'a>(
    prefix: char,
    all: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Vec<AgentCommand> {
    let mut names = HashSet::new();
    let allowed = |c: char| (c.is_alphanumeric() || "-_:./".contains(c)) && !is_deceptive(c);
    let valid =
        |name: &str| (1..=MAX_COMMAND_NAME).contains(&name.len()) && name.chars().all(allowed);
    all.into_iter()
        .map(|(name, description)| (name.trim_start_matches(prefix), description))
        .filter(|(name, _)| valid(name) && names.insert(*name))
        .take(MAX_COMMANDS)
        .map(|(name, description)| AgentCommand {
            name: format!("{prefix}{name}"),
            description: description
                .map(|text| text::one_line(text, MAX_COMMAND_DESCRIPTION))
                .filter(|text| !text.is_empty()),
        })
        .collect()
}

fn is_command(text: &str, known: Option<&[AgentCommand]>, hidden: &[&str]) -> bool {
    let name = text.split(char::is_whitespace).next().unwrap_or_default();
    match known {
        Some(known) => {
            name.starts_with('/')
                && (known.iter().any(|c| c.name == name) || hidden.contains(&name))
        }
        None => text.trim_end().strip_prefix('/').is_some_and(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "-_:".contains(c))
        }),
    }
}

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn with_paths<'a>(text: &str, files: impl Iterator<Item = &'a Attachment>) -> String {
    let list: String = files.map(|file| format!("- {}\n", file.path.display())).collect();
    if list.is_empty() {
        return text.into();
    }
    let list = format!("Attached files, which you can read:\n{list}");
    if text.is_empty() { list } else { format!("{text}\n\n{list}") }
}

pub async fn run(
    request: SessionRequest,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    run_with(&Tools::detect()?, request, input, events, cancel).await
}

pub async fn run_with(
    tools: &Tools,
    mut request: SessionRequest,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    if !supports(request.engine.backend) {
        bail!(Problem::NoSessions { tool: request.engine.backend });
    }
    let provider = provider(request.engine.backend);
    let relay = Relay::from(std::mem::take(&mut request.history));
    let talk = Talk {
        relay,
        tools,
        request,
        provider,
        input,
        events,
        cancel,
        spent: Spent::default(),
        owed: String::new(),
        accepted: None,
    };
    talk.run().await
}

enum End {
    Exited { error: Option<Failure> },
    Interrupted,
    Lost,
    Refused,
    Changed { message: Message },
    Closed,
}

struct Talk<'a> {
    tools: &'a Tools,
    request: SessionRequest,
    provider: Box<dyn Provider>,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
    spent: Spent,
    owed: String,
    accepted: Option<Engine>,
    relay: Relay,
}

impl Talk<'_> {
    async fn run(mut self) -> Result<()> {
        let stays = self.provider.stays(self.request.mode);
        let mut resume = self.request.resume.take().filter(|id| valid_id(id));
        if resume.is_some() && self.kept_mb() > self.provider.max_kept_mb() {
            resume = None;
            self.forget()?;
            let _ = self.events.send(SessionEvent::Relayed).await;
        }
        if resume.is_some() {
            self.owed = std::fs::read_to_string(self.request.state.join(OWED)).unwrap_or_default();
        }
        let mut again = None;
        for process in 1.. {
            let message = match again.take() {
                Some(message) => message,
                None => match self.next_message().await {
                    Some(message) => message,
                    None => return Ok(()),
                },
            };
            let (text, files) = self.split(&message);
            if let Some(answer) = self.provider.answer(&text, resume.is_some()) {
                let ended = SessionEvent::TurnEnded { spent: Spent::default(), error: None };
                for event in [SessionEvent::Text(answer), ended] {
                    if self.events.send(event).await.is_err() {
                        return Ok(());
                    }
                }
                continue;
            }
            if resume.is_none() {
                self.owed = self.introduction();
            }
            let before = (self.relay.clone(), self.owed.clone());
            let prompt = self.compose(&text)?;
            self.relay.asked(&message);
            let mut running = match self.spawn(process, resume.as_deref(), &text, &files).await {
                Err(e) if self.refuses(&describe(&e)) => {
                    (self.relay, self.owed) = before;
                    self.go_back().await;
                    again = Some(message);
                    continue;
                }
                running => running?,
            };
            let end = self.attend(&mut running, (&prompt, &files), &mut resume).await;
            running.finish().await?;
            let end = match end {
                Ok(End::Exited { error: Some(error) }) => {
                    let error = self.explained(error);
                    self.notice(&error);
                    Ok(End::Exited { error: Some(error) })
                }
                end => end,
            };
            let error = match end? {
                End::Closed => return Ok(()),
                End::Lost => {
                    resume = None;
                    self.relay = before.0;
                    self.forget()?;
                    let _ = self.events.send(SessionEvent::Relayed).await;
                    again = Some(message);
                    continue;
                }
                End::Refused => {
                    (self.relay, self.owed) = before;
                    self.go_back().await;
                    again = Some(message);
                    continue;
                }
                End::Changed { message } => {
                    again = Some(message);
                    continue;
                }
                End::Exited { error } if stays => match error {
                    Some(error) => bail!(error),
                    None => return Ok(()),
                },
                End::Exited { error } => error,
                End::Interrupted => Some(Problem::Stopped.into()),
            };
            let ended = SessionEvent::TurnEnded { spent: std::mem::take(&mut self.spent), error };
            if self.events.send(ended).await.is_err() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn told(&self) -> String {
        match (&self.request.trees, self.request.mode.uses_sandbox()) {
            (Some(trees), true) => engines::in_checkout(trees),
            (Some(_), false) => {
                "You work directly in the user's folder and branch, where there may be \
                 uncommitted changes of theirs: do not discard or rewrite them. Commit or \
                 change branch only if they ask you to."
                    .into()
            }
            (None, true) => engines::ISOLATED.into(),
            (None, false) => {
                "You work in a Stardust worktree. Do not change branch; Stardust saves your \
                 changes when you finish."
                    .into()
            }
        }
    }

    fn introduction(&self) -> String {
        let history = match self.relay.whole() {
            history if history.is_empty() => history,
            history => format!(
                "You are continuing a conversation started with another agent. Its changes are \
                 still in this directory. This is what has been said so far:\n\n<conversation>\n\
                 {history}</conversation>\n\nNew message:\n\n"
            ),
        };
        match self.provider.knows_place() {
            true => history,
            false => engines::with_place(&self.told(), &history),
        }
    }

    fn compose(&mut self, text: &str) -> Result<String> {
        if self.owed.is_empty() {
            return Ok(text.into());
        }
        let kept = self.request.state.join(OWED);
        if self.provider.is_command(text, self.request.commands.as_deref()) {
            private_folder(&self.request.state)?;
            std::fs::write(kept, &self.owed).because(Problem::CannotPrepareSession)?;
            return Ok(text.into());
        }
        match std::fs::remove_file(kept) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).because(Problem::CannotPrepareSession);
            }
            _ => {}
        }
        Ok(std::mem::take(&mut self.owed) + text)
    }

    fn explained(&self, error: Failure) -> Failure {
        engines::limited(self.request.engine.backend, error)
    }

    fn notice(&self, error: &Failure) {
        let backend = self.request.engine.backend;
        if engines::rejects_session(backend, &error.raw()) {
            accounts::reject(self.tools, backend);
        }
    }

    fn choose(&mut self, engine: Engine) {
        if engine != self.request.engine {
            let before = std::mem::replace(&mut self.request.engine, engine);
            let accepted = self.accepted.take().unwrap_or(before);
            self.accepted = Some(accepted).filter(|accepted| *accepted != self.request.engine);
        }
    }

    fn refuses(&self, error: &Failure) -> bool {
        let backend = self.request.engine.backend;
        self.accepted.is_some() && engines::rejects_model(backend, error)
    }

    async fn go_back(&mut self) {
        if let Some(kept) = self.accepted.take() {
            let refused = std::mem::replace(&mut self.request.engine, kept.clone());
            let _ = self.events.send(SessionEvent::Refused { refused, kept }).await;
        }
    }

    fn split(&self, message: &Message) -> (String, Vec<Attachment>) {
        let native = |file: &&Attachment| self.provider.takes(file);
        let paths = message.files.iter().filter(|file| !native(file));
        let text = with_paths(&message.text, paths);
        (text, message.files.iter().filter(native).cloned().collect())
    }

    async fn next_message(&mut self) -> Option<Message> {
        loop {
            let input = tokio::select! {
                biased;
                () = self.cancel.cancelled() => None,
                input = self.input.recv() => input,
            };
            match input? {
                Input::Message(message) => return Some(message),
                Input::Engine(engine) => self.choose(engine),
                Input::Decide { .. } | Input::Interrupt => {}
            }
        }
    }

    async fn spawn(
        &self,
        process: u32,
        resume: Option<&str>,
        said: &str,
        files: &[Attachment],
    ) -> Result<Active> {
        let Self { tools, request, provider, .. } = self;
        engines::check_mode(tools, request.engine.backend, request.mode)?;
        let Limits { memory_mb, max_tasks, .. } = request.limits;
        let quota = Quota { memory_mb, max_tasks, timeout_secs: MAX_LIFE.as_secs() };
        let mut runner =
            Runner::new(request.mode, tools, &format!("{}-{process}", request.name), quota)?;
        runner.developer()?;
        let path = files::real(&request.worktree)?;
        let place = Place {
            path,
            state: request.state.clone(),
            told: self.told(),
            said: said.into(),
            files: files.into(),
        };
        let mut launch = provider.launch(tools, &request.engine, request.mode, &place, resume)?;
        accounts::read_project(tools, &mut launch, [&request.worktree, &request.repo]);
        let path = files::real(&tools.program(request.engine.backend).path)?;
        runner.agent(&path, &launch)?;
        private_folder(&request.attachments)?;
        runner.allow_read(&request.attachments)?;
        for (folder, target) in provider.kept() {
            let own = request.state.join(folder);
            private_folder(&own)?;
            runner.keep(&own, Path::new(target))?;
        }
        match &request.trees {
            Some(trees) => runner.checkout(&request.worktree, Some(trees)).await?,
            None => runner.worktree(&request.repo, &request.worktree, true).await?,
        }
        let program: Vec<_> = match launch.script {
            Some(script) => runner.shell_script(script, &path, &launch.args)?,
            None => {
                [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect()
            }
        };
        runner.spawn(&program, Stream::Piped, Stream::Piped, Stream::Piped).await
    }

    async fn follow(&mut self) -> bool {
        for event in self.provider.follow() {
            if self.events.send(event).await.is_err() {
                return false;
            }
        }
        true
    }

    fn kept_mb(&self) -> u64 {
        self.provider.kept().iter().map(|(f, _)| size(&self.request.state.join(f))).sum::<u64>()
            >> 20
    }

    fn forget(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.request.state) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).because(Problem::CannotEmptySession)
            }
            _ => Ok(()),
        }
    }

    async fn attend(
        &mut self,
        running: &mut Active,
        (prompt, files): (&str, &[Attachment]),
        resume: &mut Option<String>,
    ) -> Result<End> {
        let stays = self.provider.stays(self.request.mode);
        let launched = self.request.engine.clone();
        let mut changed = None;
        let mut stdin = running.take_stdin().expect("stdin es una tubería");
        let mut stdout = running.take_stdout().expect("stdout es una tubería");
        let mut stderr = running.take_stderr().expect("stderr es una tubería");

        let (say, mut said) = mpsc::unbounded_channel::<String>();
        let _ = say.send(self.provider.message(prompt, files));
        let mut say = (stays || self.provider.busy()).then_some(say);
        let write = async move {
            while let Some(text) = said.recv().await {
                if stdin.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
            }
        };
        let (tell, mut told) = mpsc::unbounded_channel::<Value>();
        let errors = async move {
            let (mut tail, mut buffer) = (vec![], vec![0; 4096]);
            let (mut lines, mut ready) = (Lines::new(MAX_JSON_LINE, true), vec![]);
            loop {
                let n = stderr.read(&mut buffer).await.unwrap_or(0);
                lines.feed(&buffer[..n], &mut ready);
                if n == 0 {
                    lines.finish(&mut ready);
                }
                for line in ready.drain(..) {
                    let Line::Text(line) = line else { continue };
                    if let Some(told) = told_apart(&line) {
                        let _ = tell.send(told);
                        continue;
                    }
                    tail.extend(line);
                    tail.push(b'\n');
                    tail.drain(..tail.len().saturating_sub(MAX_ERROR));
                }
                if n == 0 {
                    return String::from_utf8_lossy(&tail).into_owned();
                }
            }
        };
        tokio::pin!(write, errors);
        let (mut writing, mut listening) = (true, true);
        let mut tail = None;

        let mut resuming = resume.is_some();
        let limit = self.provider.start_limit().filter(|_| resuming);
        let deadline = tokio::time::sleep(limit.unwrap_or(MAX_LIFE));
        tokio::pin!(deadline);
        let mut silent = limit.is_some();

        let mut pending_perms: Vec<(String, Instant)> = vec![];
        let perm_deadline = tokio::time::sleep(MAX_LIFE);
        tokio::pin!(perm_deadline);

        let mut following = tokio::time::interval(FOLLOW);
        following.set_missed_tick_behavior(MissedTickBehavior::Delay);

        let mut ended = None;
        let mut lines = Lines::new(MAX_JSON_LINE, false);
        let (mut buffer, mut ready) = (vec![0; 32 * 1024], vec![]);
        loop {
            if let Some(next_at) = pending_perms.iter().map(|(_, at)| *at).min() {
                perm_deadline.as_mut().reset(next_at);
            }
            let n = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    let deny = self.provider.deny_pending();
                    if !deny.is_empty() && let Some(open) = &say {
                        let _ = open.send(deny);
                    }
                    return Ok(End::Closed);
                }
                () = &mut write, if writing => {
                    writing = false;
                    continue;
                }
                text = &mut errors, if tail.is_none() => {
                    tail = Some(text);
                    continue;
                }
                Some(told) = told.recv() => {
                    if !self.pass_on(&told).await {
                        return Ok(End::Closed);
                    }
                    continue;
                }
                () = &mut perm_deadline, if !pending_perms.is_empty() => {
                    let now = Instant::now();
                    let expired: Vec<String> = pending_perms
                        .extract_if(.., |(_, at)| *at <= now)
                        .map(|(id, _)| id)
                        .collect();
                    for id in expired {
                        let reply = self.provider.decide(&id, PermissionDecision::Deny);
                        if !reply.is_empty() && let Some(open) = &say {
                            let _ = open.send(reply);
                        }
                        if self.events.send(SessionEvent::PermissionSettled { id }).await.is_err() {
                            return Ok(End::Closed);
                        }
                    }
                    continue;
                }
                input = self.input.recv(), if listening => {
                    match input {
                        Some(Input::Engine(engine)) => self.choose(engine),
                        Some(Input::Decide { id, decision }) => {
                            pending_perms.retain(|(p, _)| p != &id);
                            let reply = self.provider.decide(&id, decision);
                            if !reply.is_empty() && let Some(open) = &say {
                                let _ = open.send(reply);
                            }
                            if self.events.send(SessionEvent::PermissionSettled { id }).await.is_err() {
                                return Ok(End::Closed);
                            }
                        }
                        Some(Input::Message(message)) if stays && self.request.engine != launched => {
                            (say, listening, changed) = (None, false, Some(message));
                            deadline.as_mut().reset(Instant::now() + CLOSE_LIMIT);
                        }
                        Some(Input::Message(message)) => {
                            if let Some(say) = say.as_ref().filter(|_| stays) {
                                let (text, files) = self.split(&message);
                                let prompt = self.compose(&text)?;
                                let _ = say.send(self.provider.message(&prompt, &files));
                                self.relay.asked(&message);
                            }
                        }
                        Some(Input::Interrupt) => {
                            let deny = self.provider.deny_pending();
                            if !deny.is_empty() && let Some(open) = &say {
                                let _ = open.send(deny);
                            }
                            for (id, _) in pending_perms.drain(..) {
                                let _ = self.events.send(SessionEvent::PermissionSettled { id }).await;
                            }
                            match (self.provider.interrupt(), &say) {
                                (Some(text), Some(say)) => {
                                    let _ = say.send(text);
                                }
                                _ => {
                                    self.spent = ended.map(|(spent, _)| spent).unwrap_or_default();
                                    return Ok(End::Interrupted);
                                }
                            }
                        }
                        None => {
                            listening = false;
                            let deny = self.provider.deny_pending();
                            if !deny.is_empty() && let Some(open) = &say {
                                let _ = open.send(deny);
                            }
                            for (id, _) in pending_perms.drain(..) {
                                let _ = self.events.send(SessionEvent::PermissionSettled { id }).await;
                            }
                            say = say.filter(|_| self.provider.busy());
                        }
                    }
                    continue;
                }
                () = &mut deadline, if silent || changed.is_some() => match changed {
                    Some(message) => return Ok(End::Changed { message }),
                    None => return Ok(End::Lost),
                },
                _ = following.tick(), if self.provider.following() => {
                    if !self.follow().await {
                        return Ok(End::Closed);
                    }
                    continue;
                }
                n = stdout.read(&mut buffer) => n?,
            };
            if n == 0 {
                if !self.follow().await {
                    return Ok(End::Closed);
                }
                break;
            }
            lines.feed(&buffer[..n], &mut ready);
            for line in ready.drain(..) {
                let Line::Text(line) = line else { continue };
                let Ok(event) = serde_json::from_slice(&line) else { continue };
                for event in self.provider.parse(&event) {
                    let mut event = match event {
                        SessionEvent::Started { id } => {
                            if !valid_id(&id) || resume.as_ref() == Some(&id) {
                                continue;
                            }
                            *resume = Some(id.clone());
                            SessionEvent::Started { id }
                        }
                        SessionEvent::Commands(mut commands) => {
                            commands.retain(|c| !self.provider.hidden().contains(&&c.name[..]));
                            self.request.commands = Some(commands.clone());
                            SessionEvent::Commands(commands)
                        }
                        SessionEvent::PermissionRequest { id, tool, detail, allow_session } => {
                            pending_perms.push((id.clone(), Instant::now() + PERMISSION_WAIT));
                            SessionEvent::PermissionRequest { id, tool, detail, allow_session }
                        }
                        SessionEvent::TurnEnded { error: Some(error), .. }
                            if resuming && self.provider.lost(&error.raw()) =>
                        {
                            return Ok(End::Lost);
                        }
                        SessionEvent::TurnEnded { error: Some(error), .. }
                            if self.refuses(&error) =>
                        {
                            return Ok(End::Refused);
                        }
                        SessionEvent::TurnEnded { spent, error } if !stays => {
                            ended = Some((spent, error));
                            continue;
                        }
                        SessionEvent::Text(_)
                        | SessionEvent::Step { .. }
                        | SessionEvent::TurnEnded { .. } => {
                            resuming = false;
                            event
                        }
                        event => event,
                    };
                    if let SessionEvent::TurnEnded { error: None, .. } = event {
                        self.accepted = None;
                    }
                    if let SessionEvent::TurnEnded { error, .. } = &mut event
                        && let Some(raw) = error.take()
                    {
                        let explained = self.explained(raw);
                        self.notice(&explained);
                        *error = Some(explained);
                    }
                    self.relay.answered(&event);
                    if self.events.send(event).await.is_err() {
                        let deny = self.provider.deny_pending();
                        if !deny.is_empty()
                            && let Some(open) = &say
                        {
                            let _ = open.send(deny);
                        }
                        return Ok(End::Closed);
                    }
                }
            }
            if let Some(open) = &say {
                let _ = open.send(self.provider.reply());
                if self.provider.broken() || !(stays && listening || self.provider.busy()) {
                    say = None;
                }
            }
            silent = silent && !self.provider.moving();
        }
        if let Some(message) = changed {
            return Ok(End::Changed { message });
        }
        let tail = match tail {
            Some(tail) => tail,
            None => errors.await,
        };
        while let Ok(told) = told.try_recv() {
            if !self.pass_on(&told).await {
                return Ok(End::Closed);
            }
        }
        let failure: Option<Failure> = match running.wait().await? {
            Some(0) => None,
            code => {
                let (tool, tail) = (self.request.engine.backend, text::clean(&tail));
                Some(Problem::ToolEnded { tool, code, silent: false, tail }.into())
            }
        };
        if resuming && failure.as_ref().is_some_and(|e| self.provider.lost(&e.raw())) {
            return Ok(End::Lost);
        }
        if failure.as_ref().is_some_and(|e| self.refuses(e)) {
            return Ok(End::Refused);
        }
        let error = match ended {
            Some((spent, error)) => {
                self.spent = spent;
                if error.is_none() {
                    self.accepted = None;
                }
                error.or(failure)
            }
            None => failure,
        };
        Ok(End::Exited { error })
    }

    async fn pass_on(&mut self, told: &Value) -> bool {
        for event in self.provider.told(told) {
            if self.events.send(event).await.is_err() {
                return false;
            }
        }
        true
    }
}

pub(crate) fn told_apart(line: &[u8]) -> Option<Value> {
    let mut line: Value = serde_json::from_slice(line).ok()?;
    line.get_mut(TOLD).map(Value::take)
}

fn private_folder(path: &Path) -> Result<()> {
    stardust_system::files::private_folder(path).because(Problem::CannotPrepareSession)
}

fn size(path: &Path) -> u64 {
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str, description: Option<&str>) -> AgentCommand {
        AgentCommand { name: name.into(), description: description.map(Into::into) }
    }

    #[test]
    fn offered_commands_are_clean_and_bounded() {
        let long = "x".repeat(MAX_COMMAND_NAME + 1);
        let all = [
            ("compact", Some("\u{1b}[31mResume\u{202e}\nmás")),
            ("/init", None),
            ("compact", Some("otra vez")),
            ("git/commit", Some(" ")),
            ("", None),
            ("dos palabras", None),
            ("in\u{3164}visible", None),
            (&long, None),
        ];
        let expected = [
            command("/compact", Some("Resume‹U+202E›")),
            command("/init", None),
            command("/git/commit", None),
        ];
        assert_eq!(offered('/', all), expected);
        assert_eq!(offered('$', [("revisar", None)]), [command("$revisar", None)]);

        let names: Vec<_> = (0..MAX_COMMANDS + 5).map(|n| n.to_string()).collect();
        let about = "ñ".repeat(MAX_COMMAND_DESCRIPTION);
        let many = offered('/', names.iter().map(|n| (&n[..], Some(&about[..]))));
        assert_eq!(many.len(), MAX_COMMANDS);
        let about = many[0].description.as_ref().unwrap();
        assert!(about.len() <= MAX_COMMAND_DESCRIPTION);
    }

    #[test]
    fn only_what_the_agent_offers_is_a_command() {
        let known = [command("/compact", None), command("$revisar", None)];
        let is = |text: &str| is_command(text, Some(&known), &["/clear"]);
        for text in ["/compact", "/compact lo de ayer", "/compact\nahora", "/clear"] {
            assert!(is(text), "{text}");
        }
        for text in [
            "/home/x/a.rs está roto",
            "/compacta",
            "/tmp",
            "usa /compact",
            " /compact",
            "$revisar",
            "",
        ] {
            assert!(!is(text), "{text}");
        }
        assert!(!is_command("/compact", Some(&[]), &[]));
    }

    #[test]
    fn without_a_list_only_a_lone_name_is_a_command() {
        for text in ["/compact", "/plugin:revisar\n"] {
            assert!(is_command(text, None, &[]), "{text}");
        }
        for text in ["/usuarios devuelve 404", "/home/x/a.rs", "/", "$revisar", "hola"] {
            assert!(!is_command(text, None, &[]), "{text}");
        }
    }

    #[test]
    fn ids_cannot_become_options() {
        assert!(valid_id("20ae039a-cb6a-409e-9d70-ef825d042228") && valid_id("ses_e2b459d3"));
        for bad in ["", "-r", "--model=x", "a b", "../x", "a\n", &"a".repeat(101)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }
}
