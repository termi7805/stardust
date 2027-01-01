use std::{
    collections::VecDeque,
    ffi::OsString,
    io::ErrorKind,
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, SystemTime},
};

use anyhow::{Result, bail};
use stardust_core::{
    Engine, PERMISSION_WAIT, PermissionDecision, PermissionMode, Problem, Spent,
    protocol::MAX_LOG_LINES,
};
use stardust_system::{
    files::{self, private_file},
    process::{self, Pipe},
};
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval, sleep},
};
use tokio_util::sync::CancellationToken;

use crate::{
    accounts, ask,
    engines::{self, Stream},
    problem::{Because, describe},
    sandbox::{
        Active, Enforcement, ISOLATION, Quota, Runner, Stream as SandboxStream, Tools,
        paths::SCRIPT_NAME,
    },
    session::told_apart,
    text::{self, Line, Lines},
};

const MAX_JSON_LINE: usize = 1024 * 1024;
const MAX_SUMMARY: usize = 16 * 1024;
const KEY_WARNING: &str = "⚠ el agente recibe una clave de API que no caduca. Si la filtrara, \
                           serviría hasta que la revoques: mejor una con límite de gasto";
const TAIL_LINES: usize = 20;
const FLUSH_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub enum Job {
    Agent { prompt: String, engine: Engine, may_ask: bool },
    Command { run: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(String),
    Asks(Vec<String>),
    Failed { code: i32, tail: String },
}

#[derive(Clone, Debug)]
pub struct RunRequest {
    pub name: String,
    pub job: Job,
    pub mode: PermissionMode,
    pub worktree: PathBuf,
    pub repo: PathBuf,
    pub log_path: PathBuf,
    pub limits: Limits,
    pub read_only: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub memory_mb: u64,
    pub max_tasks: u32,
    pub timeout_secs: u64,
    pub max_log_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunEvent {
    StepStarted { id: String, tool: String, detail: String },
    StepEnded { id: String, failed: bool },
    PermissionRequest { id: String, tool: String, detail: String, allow_session: bool },
    PermissionSettled { id: String },
    Model(String),
    Text(String),
    Spent(Spent),
    LogLines(u64),
}

pub async fn run(
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    run_with(&Tools::detect()?, request, events, cancel).await
}

pub async fn run_with(
    tools: &Tools,
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    run_interactive(tools, request, events, None, cancel).await
}

pub async fn run_interactive(
    tools: &Tools,
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    decisions: Option<mpsc::Receiver<(String, PermissionDecision)>>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    let mut log = Log::create(&request.log_path, request.limits.max_log_bytes).await?;
    let result = execute(tools, &request, &mut log, &events, decisions, &cancel).await;
    let problem = match &result {
        Err(error) => {
            let problem = describe(error);
            if let Some(backend) = problem.signed_out() {
                accounts::reject(tools, backend);
            }
            Some(problem)
        }
        Ok(Outcome::Failed { code, .. }) => Some(ended(Some(*code), "").into()),
        Ok(_) => None,
    };
    if let Some(problem) = problem {
        let text = stardust_texts::failure(&problem);
        log.write(&format!("✗ {}", text.lines().next().unwrap_or_default())).await?;
    }
    log.flush().await?;
    let _ = events.try_send(RunEvent::LogLines(log.lines));
    result
}

async fn execute(
    tools: &Tools,
    request: &RunRequest,
    log: &mut Log,
    events: &mpsc::Sender<RunEvent>,
    decisions: Option<mpsc::Receiver<(String, PermissionDecision)>>,
    cancel: &CancellationToken,
) -> Result<Outcome> {
    if cancel.is_cancelled() {
        bail!(Problem::Cancelled);
    }
    let Limits { memory_mb, max_tasks, timeout_secs, .. } = request.limits;
    let quota = Quota { memory_mb, max_tasks, timeout_secs };
    if let Job::Agent { engine, .. } = &request.job {
        engines::check_mode(tools, engine.backend, request.mode)?;
    }
    let mut runner = Runner::new(request.mode, tools, &request.name, quota)?;
    runner.developer()?;
    let (reader, writer) = std::io::pipe()?;
    let plain = process::pipe(reader)?;
    let (program, agent, stdin, stdout): (Vec<OsString>, _, _, SandboxStream) = match &request.job {
        Job::Command { run } => {
            let script = runner.stage_file(SCRIPT_NAME, run.as_bytes())?;
            let stdout = SandboxStream::Writer(writer.try_clone()?);
            (runner.shell_file(&script), None, SandboxStream::Null, stdout)
        }
        Job::Agent { prompt, engine, may_ask } => {
            let asking = may_ask.then(|| ask::instructions(prompt));
            let prompt = asking.as_deref().unwrap_or(prompt);
            let place = if request.mode.uses_sandbox() {
                engines::ISOLATED
            } else {
                "You work in a Stardust worktree. Do not change branch; Stardust saves your \
                 changes when you finish."
            };
            let mut launch = engines::launch(tools, engine, request.mode, place, prompt)?;
            accounts::read_project(tools, &mut launch, [&request.worktree, &request.repo]);
            let worktree_canon = files::real(&request.worktree)?;
            if let Some(client) = &mut launch.acp {
                client.cwd = worktree_canon.clone();
            }
            if let Some(server) = &mut launch.codex_app_server {
                server.cwd = worktree_canon;
            }
            if request.mode.uses_sandbox() && ISOLATION.memory == Enforcement::Watchdog {
                log.write(stardust_texts::t!(problem.sandbox_watchdog_limits)).await?;
            }
            if launch.long_lived_key {
                log.write(KEY_WARNING).await?;
            }
            let path = files::real(&tools.program(engine.backend).path)?;
            runner.agent(&path, &launch)?;
            let args = launch.args.into_iter().map(Into::into);
            let program = [path.into()].into_iter().chain(args).collect();
            let agent = Agent {
                input: launch.input,
                stream: Stream::new(engine.backend, launch.acp, launch.codex_app_server),
                may_ask: *may_ask,
                keep_stdin_open: request.mode.asks(),
            };
            (program, Some(agent), SandboxStream::Piped, SandboxStream::Piped)
        }
    };
    runner.worktree(&request.repo, &request.worktree, !request.read_only).await?;
    let mut running = runner.spawn(&program, stdin, stdout, SandboxStream::Writer(writer)).await?;
    let result = drive(
        &mut running,
        plain,
        agent,
        log,
        events,
        decisions,
        Duration::from_secs(timeout_secs),
        cancel,
    )
    .await;
    running.finish().await?;
    result
}

struct Agent {
    input: String,
    stream: Stream,
    may_ask: bool,
    keep_stdin_open: bool,
}

#[allow(clippy::too_many_arguments)]
async fn drive(
    running: &mut Active,
    mut plain: Pipe,
    agent: Option<Agent>,
    log: &mut Log,
    events: &mpsc::Sender<RunEvent>,
    mut decisions: Option<mpsc::Receiver<(String, PermissionDecision)>>,
    limit: Duration,
    cancel: &CancellationToken,
) -> Result<Outcome> {
    let may_ask = agent.as_ref().is_some_and(|a| a.may_ask);
    let keep_stdin_open = agent.as_ref().is_some_and(|a| a.keep_stdin_open);
    let (input, mut agent) = agent.map(|a| (a.input, a.stream)).unzip();
    let mut json: Pin<Box<dyn AsyncRead + Send>> = match running.take_stdout() {
        Some(stdout) => Box::pin(stdout),
        None => Box::pin(tokio::io::empty()),
    };
    let stdin = running.take_stdin();
    let (say, mut said) = mpsc::unbounded_channel::<String>();
    let _ = say.send(input.unwrap_or_default());
    let mut say = (keep_stdin_open || agent.as_ref().is_some_and(Stream::listening)).then_some(say);
    let send_input = async {
        let Some(mut stdin) = stdin else { return };
        while let Some(text) = said.recv().await {
            if stdin.write_all(text.as_bytes()).await.is_err() {
                return;
            }
        }
        let _ = stdin.shutdown().await;
    };
    let pump = async {
        let (mut plain_lines, mut json_lines) =
            (Lines::new(MAX_JSON_LINE, true), Lines::new(MAX_JSON_LINE, false));
        let (mut plain_buf, mut json_buf) = (vec![0; 32 * 1024], vec![0; 32 * 1024]);
        let (mut plain_open, mut json_open) = (true, true);
        let mut ticker = interval(FLUSH_EVERY);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut reported = 0;
        let mut busy = Duration::ZERO;
        let mut lines = vec![];
        let mut pending_perms: Vec<(String, Instant)> = vec![];
        let mut remaining = limit;
        let mut work_started = Instant::now();
        let run_deadline = sleep(remaining);
        tokio::pin!(run_deadline);
        let perm_deadline = sleep(PERMISSION_WAIT);
        tokio::pin!(perm_deadline);

        while plain_open || json_open {
            let waiting = !pending_perms.is_empty();
            if waiting {
                if let Some(next_at) = pending_perms.iter().map(|(_, at)| *at).min() {
                    perm_deadline.as_mut().reset(next_at);
                }
            } else {
                run_deadline.as_mut().reset(work_started + remaining);
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    if let (Some(agent), Some(open)) = (&mut agent, &say) {
                        agent.deny_pending();
                        let reply = agent.reply();
                        if !reply.is_empty() {
                            let _ = open.send(reply);
                        }
                    }
                    say = None;
                    bail!(Problem::Cancelled);
                }
                () = &mut run_deadline, if !waiting => {
                    say = None;
                    bail!(Problem::TimedOut { secs: limit.as_secs() });
                }
                () = &mut perm_deadline, if waiting => {
                    let now = Instant::now();
                    let expired: Vec<String> = pending_perms
                        .extract_if(.., |(_, at)| *at <= now)
                        .map(|(id, _)| id)
                        .collect();
                    for id in expired {
                        if let (Some(agent), Some(open)) = (&mut agent, &say) {
                            agent.decide(&id, PermissionDecision::Deny);
                            let reply = agent.reply();
                            if !reply.is_empty() {
                                let _ = open.send(reply);
                            }
                        }
                        let _ = events.send(RunEvent::PermissionSettled { id }).await;
                    }
                    if pending_perms.is_empty() {
                        work_started = Instant::now();
                    }
                }
                dec = async {
                    match &mut decisions {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if decisions.is_some() => {
                    match dec {
                        Some((id, decision)) => {
                            pending_perms.retain(|(p, _)| p != &id);
                            if let (Some(agent), Some(open)) = (&mut agent, &say) {
                                agent.decide(&id, decision);
                                let reply = agent.reply();
                                if !reply.is_empty() {
                                    let _ = open.send(reply);
                                }
                            }
                            let _ = events.send(RunEvent::PermissionSettled { id }).await;
                            if pending_perms.is_empty() {
                                work_started = Instant::now();
                            }
                        }
                        None => {
                            decisions = None;
                            if let (Some(agent), Some(open)) = (&mut agent, &say) {
                                agent.deny_pending();
                                let reply = agent.reply();
                                if !reply.is_empty() {
                                    let _ = open.send(reply);
                                }
                            }
                            for (id, _) in pending_perms.drain(..) {
                                let _ = events.send(RunEvent::PermissionSettled { id }).await;
                            }
                            work_started = Instant::now();
                        }
                    }
                }
                n = plain.read(&mut plain_buf), if plain_open => {
                    let n = n?;
                    plain_open = n > 0;
                    plain_lines.feed(&plain_buf[..n], &mut lines);
                    if !plain_open {
                        plain_lines.finish(&mut lines);
                    }
                    for line in lines.drain(..) {
                        let Line::Text(line) = line else { continue };
                        let told = agent.as_mut().zip(told_apart(&line));
                        let Some((agent, told)) = told else {
                            log.write(&String::from_utf8_lossy(&line)).await?;
                            continue;
                        };
                        pass_on(agent.told(&told), log, events).await?;
                    }
                }
                n = json.read(&mut json_buf), if json_open => {
                    let n = n?;
                    json_open = n > 0;
                    json_lines.feed(&json_buf[..n], &mut lines);
                    if !json_open {
                        json_lines.finish(&mut lines);
                    }
                    for line in lines.drain(..) {
                        let started = Instant::now();
                        let news = match (line, &mut agent) {
                            (Line::Text(line), Some(agent)) => agent.line(&line),
                            _ => ("[evento demasiado largo, omitido]".into(), vec![]),
                        };
                        busy += started.elapsed();
                        let mut filtered = Vec::with_capacity(news.1.len());
                        for event in news.1 {
                            if let RunEvent::PermissionRequest { ref id, .. } = event {
                                if decisions.is_some() {
                                    if pending_perms.is_empty() {
                                        remaining = remaining.saturating_sub(work_started.elapsed());
                                    }
                                    pending_perms.push((id.clone(), Instant::now() + PERMISSION_WAIT));
                                    filtered.push(event);
                                } else if let Some(agent) = &mut agent {
                                    agent.decide(id, PermissionDecision::Deny);
                                }
                            } else {
                                filtered.push(event);
                            }
                        }
                        if let (Some(agent), Some(open)) = (&mut agent, &say) {
                            let reply = agent.reply();
                            if !reply.is_empty() {
                                let _ = open.send(reply);
                            }
                            if !keep_stdin_open && !agent.listening() {
                                say = None;
                            }
                        }
                        pass_on((news.0, filtered), log, events).await?;
                    }
                    if busy > Duration::from_millis(1) {
                        sleep(busy * 3).await;
                        busy = Duration::ZERO;
                    }
                }
                _ = ticker.tick() => {
                    log.flush().await?;
                    if reported != log.lines && events.try_send(RunEvent::LogLines(log.lines)).is_ok() {
                        reported = log.lines;
                    }
                }
            }
            if !json_open {
                say = None;
            }
        }
        anyhow::Ok(())
    };
    let ((), pumped) = tokio::join!(send_input, pump);
    pumped?;
    log.flush().await?;
    let tail = log.tail();
    let code = running.wait().await.because(Problem::Other { detail: tail.clone() })?;
    match (agent, code) {
        (Some(agent), code) => {
            let answer = agent.outcome(code, &tail)?;
            Ok(match if may_ask { ask::parse(&answer)? } else { Outcome::Done(answer) } {
                Outcome::Done(text) => {
                    Outcome::Done(text::truncate(text::clean(&text), MAX_SUMMARY))
                }
                asks => asks,
            })
        }
        (None, Some(0)) => Ok(Outcome::Done(tail)),
        (None, Some(code)) if code != KILLED => Ok(Outcome::Failed { code, tail }),
        (None, code) => bail!(ended(code, &tail)),
    }
}

async fn pass_on(
    (text, new): (String, Vec<RunEvent>),
    log: &mut Log,
    events: &mpsc::Sender<RunEvent>,
) -> Result<()> {
    if !text.is_empty() {
        log.write(text.trim_end_matches('\n')).await?;
    }
    for event in new {
        let _ = events.send(event).await;
    }
    Ok(())
}

const CLOCK_SLACK: Duration = Duration::from_millis(20);

pub async fn touched(root: &Path, since: SystemTime) -> bool {
    let (root, since) = (root.to_owned(), since - CLOCK_SLACK);
    let look = tokio::task::spawn_blocking(move || {
        let mut folders = vec![root.clone()];
        if changed(&root, since)? {
            return Ok(true);
        }
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let entry = entry?;
                if changed(&entry.path(), since)? {
                    return Ok(true);
                }
                if entry.file_type()?.is_dir() {
                    folders.push(entry.path());
                }
            }
        }
        std::io::Result::Ok(false)
    });
    !matches!(look.await, Ok(Ok(false)))
}

#[cfg(unix)]
fn changed(path: &Path, since: SystemTime) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let info = path.symlink_metadata()?;
    let (Ok(secs), Ok(nanos)) = (u64::try_from(info.ctime()), u32::try_from(info.ctime_nsec()))
    else {
        return Ok(true);
    };
    Ok(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos) >= since)
}

#[cfg(not(unix))]
fn changed(_: &Path, _: SystemTime) -> std::io::Result<bool> {
    Ok(true)
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn any_change_is_noticed_even_with_an_old_date() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("a/b");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(inside.join("x"), "1").unwrap();
    std::fs::write(inside.join("y"), "1").unwrap();
    let pause = || std::thread::sleep(Duration::from_millis(60));
    pause();
    let now = SystemTime::now();
    std::fs::read(inside.join("x")).unwrap();
    assert!(!touched(dir.path(), now).await);
    std::fs::write(inside.join("x"), "2").unwrap();
    let file = std::fs::File::options().write(true).open(inside.join("x")).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    assert!(touched(dir.path(), now).await);
    pause();
    let now = SystemTime::now();
    assert!(!touched(dir.path(), now).await);
    std::fs::remove_file(inside.join("y")).unwrap();
    assert!(touched(dir.path(), now).await);
    assert!(touched(&dir.path().join("no"), now).await, "si no se puede mirar, cuenta");
}

const KILLED: i32 = 137;

fn ended(code: Option<i32>, tail: &str) -> Problem {
    Problem::CommandEnded { code, fixes: 0, tail: tail.into() }
}

struct Log {
    file: BufWriter<File>,
    lines: u64,
    bytes: u64,
    max_bytes: u64,
    full: bool,
    last: VecDeque<String>,
}

impl Log {
    async fn create(path: &Path, max_bytes: u64) -> Result<Self> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        private_file(&mut options);
        let file = tokio::fs::OpenOptions::from(options)
            .open(path)
            .await
            .because(Problem::CannotCreate { path: path.into() })?;
        let file = BufWriter::new(file);
        Ok(Self { file, lines: 0, bytes: 0, max_bytes, full: false, last: VecDeque::new() })
    }

    async fn write(&mut self, text: &str) -> Result<()> {
        for mut line in text.split('\n') {
            line = line.strip_suffix('\r').unwrap_or(line);
            loop {
                let (piece, rest) = line.split_at(line.floor_char_boundary(text::MAX_LINE));
                self.push(text::truncate(text::clean(piece), text::MAX_LINE)).await?;
                line = rest;
                if line.is_empty() {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn push(&mut self, line: String) -> Result<()> {
        if !self.full {
            let cut = format!("[log recortado al llegar a {} bytes]", self.max_bytes);
            let size = |s: &str| s.len() as u64 + 1;
            self.full = self.bytes + size(&line) + size(&cut) > self.max_bytes;
            let text = if self.full { &cut } else { &line };
            self.file.write_all(text.as_bytes()).await?;
            self.file.write_all(b"\n").await?;
            self.bytes += size(text);
            self.lines += 1;
        }
        if self.last.len() == TAIL_LINES {
            self.last.pop_front();
        }
        self.last.push_back(line);
        Ok(())
    }

    async fn flush(&mut self) -> Result<()> {
        Ok(self.file.flush().await?)
    }

    fn tail(&self) -> String {
        let lines = self.last.iter().map(String::as_str);
        let lines: Vec<&str> = lines.skip_while(|line| line.trim().is_empty()).collect();
        lines.join("\n").trim_end().to_owned()
    }
}

pub async fn read_log(path: &Path, start: u64, count: u32) -> Result<Vec<String>> {
    let file = match File::open(path).await {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        file => file.because(Problem::CannotRead { path: path.into() })?,
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let count = count.min(MAX_LOG_LINES) as usize;
    let (mut lines, mut line, mut index) = (vec![], vec![], 0);
    while lines.len() < count {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if !line.is_empty() {
                lines.push(finish_line(&line));
            }
            break;
        }
        let newline = chunk.iter().position(|b| *b == b'\n');
        if index >= start {
            let room = text::MAX_LINE + 1 - line.len();
            line.extend(chunk[..newline.unwrap_or(chunk.len())].iter().take(room));
        }
        if newline.is_some() {
            if index >= start {
                lines.push(finish_line(&line));
                line.clear();
            }
            index += 1;
        }
        let used = newline.map_or(chunk.len(), |n| n + 1);
        reader.consume(used);
    }
    Ok(lines)
}

fn finish_line(bytes: &[u8]) -> String {
    text::truncate(text::clean(&String::from_utf8_lossy(bytes)), text::MAX_LINE)
}
