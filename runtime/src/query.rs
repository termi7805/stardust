use std::{
    ffi::OsString,
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use stardust_core::{Backend, Problem};
use stardust_system::files;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    time::timeout,
};

use crate::{
    Tools, accounts,
    engines::Launch,
    problem::Because,
    sandbox::{Quota, Runner, Stream},
    text,
};

pub(crate) const LIMIT: Duration = Duration::from_secs(25);
const QUOTA: Quota = Quota { memory_mb: 2048, max_tasks: 256, timeout_secs: LIMIT.as_secs() };
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

pub(crate) struct Answer {
    pub output: String,
    pub errors: String,
    pub code: Option<i32>,
}

pub(crate) enum Next {
    Wait,
    Say(String),
    Done,
}

enum Stop {
    Enough(String),
    Failed(anyhow::Error),
}

pub(crate) async fn ask(
    tools: &Tools,
    backend: Backend,
    launch: Launch,
    enough: impl Fn(&str) -> bool,
) -> Result<String> {
    let next = |line: &str| if enough(line) { Next::Done } else { Next::Wait };
    converse(tools, backend, launch, next).await
}

pub(crate) async fn converse(
    tools: &Tools,
    backend: Backend,
    launch: Launch,
    next: impl FnMut(&str) -> Next,
) -> Result<String> {
    converse_in(tools, backend, |_| Ok(launch), next).await
}

pub(crate) async fn converse_in(
    tools: &Tools,
    backend: Backend,
    make_launch: impl FnOnce(&Path) -> Result<Launch>,
    next: impl FnMut(&str) -> Next,
) -> Result<String> {
    let Answer { output, errors, code } = run_in(tools, backend, make_launch, LIMIT, next).await?;
    if code != Some(0) {
        bail!(Problem::ToolFailed { tool: backend, code, reason: errors });
    }
    Ok(output)
}

pub(crate) async fn run(
    tools: &Tools,
    backend: Backend,
    launch: Launch,
    limit: Duration,
    next: impl FnMut(&str) -> Next,
) -> Result<Answer> {
    run_in(tools, backend, |_| Ok(launch), limit, next).await
}

pub(crate) async fn run_in(
    tools: &Tools,
    backend: Backend,
    make_launch: impl FnOnce(&Path) -> Result<Launch>,
    limit: Duration,
    next: impl FnMut(&str) -> Next,
) -> Result<Answer> {
    let path = files::real(&tools.program(backend).path)?;
    static READS: AtomicU32 = AtomicU32::new(0);
    let number = READS.fetch_add(1, Ordering::Relaxed);
    let unit = format!("consulta-{}-{number}", std::process::id());
    let shared = accounts::shared(tools, backend);
    let mut runner = Runner::query(tools, &unit, QUOTA, backend, shared)?;
    runner.developer()?;
    let home = runner.home().to_owned();
    let launch = make_launch(&home)?;
    ensure!(launch.shared_session == shared, Problem::CannotPrepareAccount);
    runner.agent(&path, &launch)?;
    if !shared {
        runner.chdir(&home);
    }
    let program: Vec<OsString> = match launch.script {
        Some(script) => runner.shell_script(script, &path, &launch.args)?,
        None => [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect(),
    };
    let mut running = runner.spawn(&program, Stream::Piped, Stream::Piped, Stream::Piped).await?;
    let stdout = running.take_stdout().expect("stdout es una tubería");
    let stderr = running.take_stderr().expect("stderr es una tubería");
    let mut stdin = running.take_stdin().filter(|_| !launch.input.is_empty());
    let result = timeout(limit, async {
        if let Some(stdin) = &mut stdin {
            let _ = stdin.write_all(launch.input.as_bytes()).await;
        }
        let errors = async { read(stderr).await.map_err(Stop::Failed) };
        let answers = read_until(stdout, stdin.as_mut(), next);
        let (output, errors) = match tokio::try_join!(answers, errors) {
            Ok(both) => both,
            Err(Stop::Enough(output)) => return Ok((output, String::new(), Some(0))),
            Err(Stop::Failed(e)) => return Err(e),
        };
        let reason = errors.lines().rfind(|line| !line.trim().is_empty()).unwrap_or_default();
        let reason = text::one_line(reason, 300);
        let code = running.wait().await.because(Problem::Other { detail: reason.clone() })?;
        anyhow::Ok((output, reason, code))
    })
    .await;
    running.finish().await?;
    let (output, errors, code) =
        result.ok().because(Problem::NoReplyInTime { tool: backend })??;
    Ok(Answer { output, errors, code })
}

async fn read_until(
    from: impl AsyncRead + Unpin,
    mut to: Option<&mut (impl AsyncWrite + Unpin)>,
    mut next: impl FnMut(&str) -> Next,
) -> Result<String, Stop> {
    let mut from = BufReader::new(from.take(MAX_OUTPUT));
    let mut all = vec![];
    loop {
        let start = all.len();
        let read = from.read_until(b'\n', &mut all).await.map_err(|e| Stop::Failed(e.into()))?;
        let text = || String::from_utf8_lossy(&all).into_owned();
        if read == 0 {
            return Ok(text());
        }
        match next(String::from_utf8_lossy(&all[start..]).trim_end()) {
            Next::Wait => {}
            Next::Say(answer) => {
                if let Some(to) = &mut to {
                    let _ = to.write_all(answer.as_bytes()).await;
                }
            }
            Next::Done => return Err(Stop::Enough(text())),
        }
    }
}

async fn read(from: impl AsyncRead + Unpin) -> Result<String> {
    let mut bytes = vec![];
    let read = from.take(MAX_OUTPUT).read_to_end(&mut bytes).await?;
    ensure!((read as u64) < MAX_OUTPUT, Problem::TooMuchOutput);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
