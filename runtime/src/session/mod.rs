use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Result, bail};
use serde_json::Value;
use stardust_core::{Backend, Engine, Failure, Problem, Usage};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::{
    accounts,
    engines::{self, Launch},
    problem::Because,
    run::Limits,
    sandbox::{Quota, Running, Sandbox, Tools},
    text::{self, Line, Lines},
};

mod antigravity;
mod claude;
mod codex;
mod opencode;

const MAX_JSON_LINE: usize = 1024 * 1024;
const MAX_ERROR: usize = 2000;
const MAX_HISTORY: usize = 48 * 1024;
const MAX_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug)]
pub struct SessionRequest {
    pub name: String,
    pub engine: Engine,
    pub repo: PathBuf,
    pub worktree: PathBuf,
    pub trees: Option<PathBuf>,
    pub state: PathBuf,
    pub resume: Option<String>,
    pub history: String,
    pub limits: Limits,
}

#[derive(Clone, Debug)]
pub enum Input {
    Message(String),
    Interrupt,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Started { id: String },
    Relayed,
    Model(String),
    Text(String),
    Step { id: String, tool: String, detail: String },
    StepEnded { id: String, failed: bool },
    Usage(Usage),
    TurnEnded { cost_usd: f64, error: Option<Failure> },
}

#[derive(Default)]
struct Place {
    path: PathBuf,
    told: String,
}

trait Provider: Send {
    fn kept(&self) -> &'static [(&'static str, &'static str)];

    fn stays(&self) -> bool;

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch>;

    fn message(&mut self, text: &str) -> String;

    fn interrupt(&mut self) -> Option<String> {
        None
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent>;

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

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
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
    request: SessionRequest,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    if !supports(request.engine.backend) {
        bail!(Problem::NoSessions { tool: request.engine.backend });
    }
    let provider = provider(request.engine.backend);
    let speaking = false;
    Talk { tools, request, provider, input, events, cancel, cost_usd: 0., speaking }.run().await
}

enum End {
    Exited { error: Option<Failure> },
    Interrupted,
    Lost,
    Closed,
}

struct Talk<'a> {
    tools: &'a Tools,
    request: SessionRequest,
    provider: Box<dyn Provider>,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
    cost_usd: f64,
    speaking: bool,
}

impl Talk<'_> {
    async fn run(mut self) -> Result<()> {
        let stays = self.provider.stays();
        let mut resume = self.request.resume.take().filter(|id| valid_id(id));
        if resume.is_some() && self.kept_mb() > self.provider.max_kept_mb() {
            resume = None;
            self.forget()?;
            let _ = self.events.send(SessionEvent::Relayed).await;
        }
        let mut again = None;
        for process in 1.. {
            let text = match again.take() {
                Some(text) => text,
                None => match self.next_message().await {
                    Some(text) => text,
                    None => return Ok(()),
                },
            };
            let history = &self.request.history;
            let prompt = if resume.is_some() || history.is_empty() {
                text.clone()
            } else {
                format!(
                    "Continúas una conversación empezada con otro agente. Sus cambios siguen en \
                     este directorio. Esto es lo hablado hasta ahora:\n\n<conversacion>\n\
                     {history}</conversacion>\n\nMensaje nuevo:\n\n{text}"
                )
            };
            let before = self.request.history.clone();
            self.asked(&text);
            let mut running = self.spawn(process, resume.as_deref()).await?;
            let end = self.attend(&mut running, &prompt, &mut resume).await;
            running.finish().await?;
            if let Ok(End::Exited { error: Some(error) }) = &end {
                self.notice(error);
            }
            let error = match end? {
                End::Closed => return Ok(()),
                End::Lost => {
                    resume = None;
                    self.request.history = before;
                    self.forget()?;
                    let _ = self.events.send(SessionEvent::Relayed).await;
                    again = Some(text);
                    continue;
                }
                End::Exited { error } if stays => match error {
                    Some(error) => bail!(error),
                    None => return Ok(()),
                },
                End::Exited { error } => error,
                End::Interrupted => Some(Problem::Stopped.into()),
            };
            let ended = SessionEvent::TurnEnded { cost_usd: self.cost_usd, error };
            if self.events.send(ended).await.is_err() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn notice(&self, error: &Failure) {
        let backend = self.request.engine.backend;
        if engines::rejects_session(backend, &error.raw()) {
            accounts::reject(self.tools, backend);
        }
    }

    fn asked(&mut self, text: &str) {
        self.note(&format!("Persona: {text}\n\n"));
    }

    fn answered(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::Text(text) if self.speaking => self.remember(text),
            SessionEvent::Text(text) if !text.trim().is_empty() => {
                self.note(&format!("Agente: {}", text.trim_start()));
                self.speaking = true;
            }
            SessionEvent::Step { tool, detail, .. } => self.note(&format!("[{tool}: {detail}]\n")),
            _ => {}
        }
    }

    fn note(&mut self, part: &str) {
        if std::mem::take(&mut self.speaking) {
            self.remember("\n\n");
        }
        self.remember(part);
    }

    fn remember(&mut self, part: &str) {
        let history = &mut self.request.history;
        history.push_str(part);
        if history.len() > MAX_HISTORY {
            history.drain(..history.ceil_char_boundary(history.len() - MAX_HISTORY));
        }
    }

    async fn next_message(&mut self) -> Option<String> {
        loop {
            let input = tokio::select! {
                biased;
                () = self.cancel.cancelled() => None,
                input = self.input.recv() => input,
            };
            if let Input::Message(text) = input? {
                return Some(text);
            }
        }
    }

    async fn spawn(&self, process: u32, resume: Option<&str>) -> Result<Running> {
        let Self { tools, request, provider, .. } = self;
        let Limits { memory_mb, max_tasks, .. } = request.limits;
        let quota = Quota { memory_mb, max_tasks, timeout_secs: MAX_LIFE.as_secs() };
        let mut sandbox = Sandbox::new(tools, &format!("{}-{process}", request.name), quota)?;
        sandbox.developer()?;
        let told = match &request.trees {
            Some(trees) => engines::in_checkout(trees),
            None => engines::ISOLATED.into(),
        };
        let place = Place { path: request.worktree.canonicalize()?, told };
        let launch = provider.launch(tools, &request.engine, &place, resume)?;
        let path = tools.program(request.engine.backend).path.canonicalize()?;
        sandbox.agent(&path, &launch)?;
        for (folder, target) in provider.kept() {
            let own = request.state.join(folder);
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&own)
                .because(Problem::CannotPrepareSession)?;
            sandbox.keep(&own, &tools.home.join(target));
        }
        match &request.trees {
            Some(trees) => sandbox.checkout(&request.worktree, Some(trees)).await?,
            None => sandbox.worktree(&request.repo, &request.worktree, true).await?,
        }
        let program: Vec<_> =
            [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect();
        sandbox.spawn(&program, Stdio::piped(), Stdio::piped(), Stdio::piped()).await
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
        running: &mut Running,
        prompt: &str,
        resume: &mut Option<String>,
    ) -> Result<End> {
        let stays = self.provider.stays();
        let mut stdin = running.child.stdin.take().expect("stdin es una tubería");
        let mut stdout = running.child.stdout.take().expect("stdout es una tubería");
        let mut stderr = running.child.stderr.take().expect("stderr es una tubería");

        let (say, mut said) = mpsc::unbounded_channel::<String>();
        let _ = say.send(self.provider.message(prompt));
        let mut say = stays.then_some(say);
        let write = async move {
            while let Some(text) = said.recv().await {
                if stdin.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
            }
        };
        let errors = async move {
            let (mut tail, mut buffer) = (vec![], vec![0; 4096]);
            while let Ok(n @ 1..) = stderr.read(&mut buffer).await {
                tail.extend_from_slice(&buffer[..n]);
                tail.drain(..tail.len().saturating_sub(MAX_ERROR));
            }
            String::from_utf8_lossy(&tail).into_owned()
        };
        tokio::pin!(write, errors);
        let (mut writing, mut listening) = (true, true);
        let mut tail = None;

        let mut resuming = resume.is_some();
        let limit = self.provider.start_limit().filter(|_| resuming);
        let deadline = tokio::time::sleep(limit.unwrap_or(MAX_LIFE));
        tokio::pin!(deadline);
        let mut silent = limit.is_some();

        let mut ended = None;
        let mut lines = Lines::new(MAX_JSON_LINE, false);
        let (mut buffer, mut ready) = (vec![0; 32 * 1024], vec![]);
        loop {
            let n = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Ok(End::Closed),
                () = &mut write, if writing => {
                    writing = false;
                    continue;
                }
                text = &mut errors, if tail.is_none() => {
                    tail = Some(text);
                    continue;
                }
                input = self.input.recv(), if listening => {
                    match input {
                        Some(Input::Message(text)) => {
                            if let Some(say) = &say {
                                let _ = say.send(self.provider.message(&text));
                                self.asked(&text);
                            }
                        }
                        Some(Input::Interrupt) => match (self.provider.interrupt(), &say) {
                            (Some(text), Some(say)) => {
                                let _ = say.send(text);
                            }
                            _ => {
                                self.cost_usd += ended.map_or(0., |(cost_usd, _)| cost_usd);
                                return Ok(End::Interrupted);
                            }
                        },
                        None => {
                            listening = false;
                            say = say.filter(|_| self.provider.busy());
                        }
                    }
                    continue;
                }
                () = &mut deadline, if silent => return Ok(End::Lost),
                n = stdout.read(&mut buffer) => n?,
            };
            if n == 0 {
                break;
            }
            lines.feed(&buffer[..n], &mut ready);
            for line in ready.drain(..) {
                let Line::Text(line) = line else { continue };
                let Ok(event) = serde_json::from_slice(&line) else { continue };
                for event in self.provider.parse(&event) {
                    let event = match event {
                        SessionEvent::Started { id } => {
                            if !valid_id(&id) || resume.as_ref() == Some(&id) {
                                continue;
                            }
                            *resume = Some(id.clone());
                            SessionEvent::Started { id }
                        }
                        SessionEvent::TurnEnded { error: Some(error), .. }
                            if resuming && self.provider.lost(&error.raw()) =>
                        {
                            return Ok(End::Lost);
                        }
                        SessionEvent::TurnEnded { cost_usd, error } if !stays => {
                            ended = Some((cost_usd, error));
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
                    if let SessionEvent::TurnEnded { error: Some(error), .. } = &event {
                        self.notice(error);
                    }
                    self.answered(&event);
                    if self.events.send(event).await.is_err() {
                        return Ok(End::Closed);
                    }
                }
            }
            if let Some(open) = &say {
                let _ = open.send(self.provider.reply());
                if self.provider.broken() || !(listening || self.provider.busy()) {
                    say = None;
                }
            }
            silent = silent && !self.provider.moving();
        }
        let tail = match tail {
            Some(tail) => tail,
            None => errors.await,
        };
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
        let error = match ended {
            Some((cost_usd, error)) => {
                self.cost_usd += cost_usd;
                error.or(failure)
            }
            None => failure,
        };
        Ok(End::Exited { error })
    }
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

    #[test]
    fn ids_cannot_become_options() {
        assert!(valid_id("20ae039a-cb6a-409e-9d70-ef825d042228") && valid_id("ses_e2b459d3"));
        for bad in ["", "-r", "--model=x", "a b", "../x", "a\n", &"a".repeat(101)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }
}
