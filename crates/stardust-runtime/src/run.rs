//! Ejecución de un nodo en sandbox. Ver `docs/security.md`.

use std::{
    collections::VecDeque,
    ffi::OsString,
    io::ErrorKind,
    os::fd::OwnedFd,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use stardust_core::{Backend, Engine, StepStatus, protocol::MAX_LOG_LINES};
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    net::unix::pipe,
    process::Child,
    sync::mpsc,
    time::{MissedTickBehavior, interval, sleep},
};
use tokio_util::sync::CancellationToken;

use crate::{
    claude,
    sandbox::{self, Tools},
    text::{self, Line, Lines},
};

/// Un evento de Claude puede incluir un archivo entero.
const MAX_JSON_LINE: usize = 8 * 1024 * 1024;
const TAIL_LINES: usize = 20;
const FLUSH_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub enum Job {
    Agent { prompt: String, engine: Engine, may_ask: bool },
    Command { run: String },
}

/// Cómo termina bien una ejecución.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Resumen que recibirán los sucesores.
    Done(String),
    /// El agente (`may_ask`) no puede seguir sin que una persona decida.
    Asks(Vec<String>),
    /// La orden terminó por sí misma con un código distinto de 0.
    Failed { code: i32, tail: String },
}

#[derive(Clone, Debug)]
pub struct RunRequest {
    /// Único por intento, `[a-z0-9-]`; da nombre a la unidad de systemd.
    pub name: String,
    pub job: Job,
    pub worktree: PathBuf,
    /// Raíz del repositorio original. El agente no la ve: solo su historial de git.
    pub repo: PathBuf,
    pub log_path: PathBuf,
    pub limits: Limits,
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
    StepStarted {
        id: String,
        tool: String,
        detail: String,
    },
    StepEnded {
        id: String,
        status: StepStatus,
    },
    /// Totales acumulados del intento.
    Usage {
        tokens: u64,
        cost_usd: f64,
    },
    /// Total de líneas escritas en el log.
    LogLines(u64),
}

/// Ejecuta hasta el final y devuelve el resultado. Al cancelar, no devuelve
/// el control hasta que no queda ningún proceso.
pub async fn run(
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    run_with(&Tools::detect()?, request, events, cancel).await
}

/// Como [`run`], con los programas indicados.
pub async fn run_with(
    tools: &Tools,
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    let mut log = Log::create(&request.log_path, request.limits.max_log_bytes).await?;
    let result = execute(tools, &request, &mut log, &events, &cancel).await;
    if let Err(error) = &result {
        // El resto del mensaje son líneas que ya están en el log.
        let error = format!("{error:#}");
        log.write(&format!("✗ {}", error.lines().next().unwrap_or_default())).await?;
    }
    log.flush().await?;
    let _ = events.try_send(RunEvent::LogLines(log.lines));
    result.map(Outcome::Done)
}

async fn execute(
    tools: &Tools,
    request: &RunRequest,
    log: &mut Log,
    events: &mpsc::Sender<RunEvent>,
    cancel: &CancellationToken,
) -> Result<String> {
    if cancel.is_cancelled() {
        bail!("cancelado");
    }
    let (program, prompt, credentials): (Vec<OsString>, _, _) = match &request.job {
        Job::Command { run } => (vec!["/bin/sh".into(), "-c".into(), run.into()], None, None),
        Job::Agent { prompt, engine, may_ask: _ } => {
            if engine.backend != Backend::Claude {
                bail!("{} aún no está disponible", engine.backend.label());
            }
            let claude = tools.claude.canonicalize().context("no se encuentra Claude Code")?;
            let args = claude::args(engine.model.as_deref()).into_iter().map(Into::into);
            let credentials = claude::credentials(&tools.credentials, &tools.runtime_dir)?;
            ([claude.into()].into_iter().chain(args).collect(), Some(prompt), Some(credentials))
        }
    };
    let credentials_path = credentials.as_ref().map(|f| f.path());
    // `_configs` debe vivir tanto como el proceso.
    let (mut command, _configs) =
        sandbox::command(tools, request, credentials_path, &program).await?;

    // Una orden usa la misma tubería para stdout y stderr, y así conserva el orden.
    let (reader, writer) = std::io::pipe()?;
    if prompt.is_some() {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(writer);
    } else {
        command.stdin(Stdio::null()).stdout(writer.try_clone()?).stderr(writer);
    }
    let plain = pipe::Receiver::from_owned_fd(OwnedFd::from(reader))?;

    let (mut child, guard) = sandbox::spawn(command, &request.name).await?;
    let limit = Duration::from_secs(request.limits.timeout_secs);
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(anyhow::anyhow!("cancelado")),
        () = sleep(limit) => Err(anyhow::anyhow!("tiempo máximo agotado ({} s)", limit.as_secs())),
        result = drive(&mut child, plain, prompt.map(String::as_str), log, events) => result,
    };
    // Primero el proceso inicial, para que no pueda crear la unidad después de detenerla.
    // `start_kill` falla si ya había terminado.
    let _ = child.start_kill();
    child.wait().await.context("no se pudo detener el proceso")?;
    guard.finish().await?;
    result
}

/// Lee la salida hasta que termina el proceso. Siempre drena, aunque el log esté lleno.
async fn drive(
    child: &mut Child,
    mut plain: pipe::Receiver,
    prompt: Option<&str>,
    log: &mut Log,
    events: &mpsc::Sender<RunEvent>,
) -> Result<String> {
    let mut agent = prompt.map(|_| claude::Stream::default());
    let mut json: Pin<Box<dyn AsyncRead + Send>> = match child.stdout.take() {
        Some(stdout) => Box::pin(stdout),
        None => Box::pin(tokio::io::empty()),
    };
    let stdin = child.stdin.take();
    let send_prompt = async {
        if let (Some(mut stdin), Some(prompt)) = (stdin, prompt) {
            // Si Claude cierra antes la entrada, el motivo estará en su salida.
            let _ = stdin.write_all(prompt.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
    };
    let pump = async {
        let (mut plain_lines, mut json_lines) =
            (Lines::new(text::MAX_LINE, true), Lines::new(MAX_JSON_LINE, false));
        let (mut plain_buf, mut json_buf) = (vec![0; 32 * 1024], vec![0; 32 * 1024]);
        let (mut plain_open, mut json_open) = (true, true);
        let mut ticker = interval(FLUSH_EVERY);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut reported = 0;
        let mut lines = vec![];
        while plain_open || json_open {
            tokio::select! {
                n = plain.read(&mut plain_buf), if plain_open => {
                    let n = n?;
                    plain_open = n > 0;
                    plain_lines.feed(&plain_buf[..n], &mut lines);
                    if !plain_open {
                        plain_lines.finish(&mut lines);
                    }
                    for line in lines.drain(..) {
                        if let Line::Text(line) = line {
                            log.write(&String::from_utf8_lossy(&line)).await?;
                        }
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
                        let (mut text, mut new) = (String::new(), vec![]);
                        match (line, &mut agent) {
                            (Line::Text(line), Some(agent)) => agent.line(&line, &mut text, &mut new),
                            _ => text.push_str("[evento demasiado largo, omitido]"),
                        }
                        if !text.is_empty() {
                            log.write(text.trim_end_matches('\n')).await?;
                        }
                        for event in new {
                            let _ = events.send(event).await;
                        }
                    }
                }
                _ = ticker.tick() => {
                    log.flush().await?;
                    // Es un total: si el canal está lleno, vale el siguiente aviso.
                    if reported != log.lines && events.try_send(RunEvent::LogLines(log.lines)).is_ok() {
                        reported = log.lines;
                    }
                }
            }
        }
        anyhow::Ok(())
    };
    let ((), pumped) = tokio::join!(send_prompt, pump);
    pumped?;
    log.flush().await?;
    let status = child.wait().await?;
    let tail = log.tail();
    match agent {
        Some(agent) => agent.outcome(status.code(), &tail),
        None if status.success() => Ok(tail),
        None => bail!("la orden terminó {}\n{tail}", describe_exit(status.code())),
    }
}

pub(crate) fn describe_exit(code: Option<i32>) -> String {
    match code {
        Some(137) => "a la fuerza (código 137): seguramente superó el límite de memoria".into(),
        Some(code) => format!("con código {code}"),
        // El límite de memoria mata a toda la unidad, incluido `bwrap`.
        None => "a la fuerza: seguramente superó el límite de memoria".into(),
    }
}

/// Log legible, limpio y con tamaño máximo.
struct Log {
    file: BufWriter<File>,
    lines: u64,
    bytes: u64,
    max_bytes: u64,
    full: bool,
    /// Últimas líneas, también las que ya no caben en el fichero.
    last: VecDeque<String>,
}

impl Log {
    async fn create(path: &Path, max_bytes: u64) -> Result<Self> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        let file = tokio::fs::OpenOptions::from(options)
            .open(path)
            .await
            .with_context(|| format!("no se pudo crear el log {}", path.display()))?;
        let file = BufWriter::new(file);
        Ok(Self { file, lines: 0, bytes: 0, max_bytes, full: false, last: VecDeque::new() })
    }

    /// Escribe una o más líneas; parte las largas.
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
            // Se reserva sitio para el aviso.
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
        let lines: Vec<&str> = self.last.iter().map(String::as_str).collect();
        lines.join("\n").trim().to_owned()
    }
}

/// Lee `count` líneas desde `start` sin cargar el fichero entero en memoria. Las líneas largas se
/// recortan y, si aún no hay log, no devuelve ninguna.
pub async fn read_log(path: &Path, start: u64, count: u32) -> Result<Vec<String>> {
    let file = match File::open(path).await {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        file => file.with_context(|| format!("no se pudo leer el log {}", path.display()))?,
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
            // Un byte de más basta para saber que hay que recortar.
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
