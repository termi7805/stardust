//! Preguntas a la propia herramienta, en su sandbox y sin gastar cuota: qué modelos ofrece, cuánto
//! se lleva gastado…

use std::{
    ffi::OsString,
    process::Stdio,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::Backend;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    time::timeout,
};

use crate::{
    Tools,
    engines::Launch,
    run::describe_exit,
    sandbox::{Quota, Sandbox},
    text,
};

const LIMIT: Duration = Duration::from_secs(25);
const QUOTA: Quota = Quota { memory_mb: 2048, max_tasks: 256, timeout_secs: LIMIT.as_secs() };
/// Codex y OpenCode cuentan mucho más que el nombre de cada modelo.
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

enum Stop {
    /// Ya está lo que se buscaba.
    Enough(String),
    Failed(anyhow::Error),
}

/// Lanza la herramienta con `launch` y devuelve lo que escribe. Vale también para las que
/// conversan: `launch.input` se envía al empezar, la entrada sigue abierta y todo acaba en cuanto
/// `enough` acepta una línea. Sin `input`, la entrada está cerrada.
pub(crate) async fn ask(
    tools: &Tools,
    backend: Backend,
    launch: Launch,
    enough: impl Fn(&str) -> bool,
) -> Result<String> {
    let name = backend.label();
    let path = tools.program(backend).path.canonicalize()?;
    // La unidad de una lectura anterior puede tardar en desaparecer.
    static READS: AtomicU32 = AtomicU32::new(0);
    let number = READS.fetch_add(1, Ordering::Relaxed);
    let unit = format!("consulta-{}-{number}", std::process::id());
    let mut sandbox = Sandbox::new(tools, &unit, QUOTA)?;
    sandbox.developer()?;
    sandbox.agent(&path, &launch)?;
    sandbox.args(["--chdir".as_ref(), tools.home.as_os_str()]);
    let program: Vec<OsString> =
        [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect();
    let mut running =
        sandbox.spawn(&program, Stdio::piped(), Stdio::piped(), Stdio::piped()).await?;
    let stdout = running.child.stdout.take().expect("stdout es una tubería");
    let stderr = running.child.stderr.take().expect("stderr es una tubería");
    let mut stdin = running.child.stdin.take().filter(|_| !launch.input.is_empty());
    let result = timeout(LIMIT, async {
        if let Some(stdin) = &mut stdin {
            // Si cierra la entrada sin leerla, su salida dirá qué ha pasado.
            let _ = stdin.write_all(launch.input.as_bytes()).await;
        }
        let errors = async { read(stderr).await.map_err(Stop::Failed) };
        let (output, errors) = match tokio::try_join!(read_until(stdout, enough), errors) {
            Ok(both) => both,
            Err(Stop::Enough(output)) => return Ok((output, String::new(), Some(0))),
            Err(Stop::Failed(e)) => return Err(e),
        };
        let reason = errors.lines().rfind(|line| !line.trim().is_empty()).unwrap_or_default();
        let reason = text::one_line(reason, 300);
        let code = running.wait().await.with_context(|| reason.clone())?;
        anyhow::Ok((output, reason, code))
    })
    .await;
    running.finish().await?;
    let (output, reason, code) =
        result.ok().with_context(|| format!("{name} no ha contestado a tiempo"))??;
    if code != Some(0) {
        bail!("{name} no ha contestado: terminó {} {reason}", describe_exit(code));
    }
    Ok(output)
}

async fn read_until(
    from: impl AsyncRead + Unpin,
    enough: impl Fn(&str) -> bool,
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
        if enough(String::from_utf8_lossy(&all[start..]).trim_end()) {
            return Err(Stop::Enough(text()));
        }
    }
}

/// Lo leído hasta el final, que no puede pasar de `MAX_OUTPUT`.
async fn read(from: impl AsyncRead + Unpin) -> Result<String> {
    let mut bytes = vec![];
    let read = from.take(MAX_OUTPUT).read_to_end(&mut bytes).await?;
    ensure!((read as u64) < MAX_OUTPUT, "ha escrito demasiado");
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
