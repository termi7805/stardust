//! Une la vista de una sesión con el agente en su sandbox. En la prueba lo hace la propia
//! ventana; en la versión definitiva será `stardustd`, para que la sesión sobreviva al cierre.

use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
};

use anyhow::{Context as _, Result, ensure};
use async_channel::{Receiver, Sender};
use stardust_core::{Backend, Engine};
use stardust_runtime::{
    Tools, git,
    session::{self, Input, SessionEvent, SessionRequest},
};
use tokio::sync::mpsc;

use crate::ui::{Ask, Tell};

const MEMORY_MB: u64 = 2048;
const MAX_DIFF: usize = 2 * 1024 * 1024;

pub struct Link {
    pub place: String,
    pub ask: Sender<Ask>,
    pub tell: Receiver<Tell>,
}

/// Prepara el worktree y deja el agente esperando el primer mensaje.
pub fn start(repo: PathBuf, model: Option<String>) -> Result<Link> {
    let repo = repo.canonicalize().context("no se encuentra el repositorio")?;
    let branch = current_branch(&repo)?;
    let name = repo.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let place = format!("{name} → {branch}");
    let (ask, asked) = async_channel::unbounded();
    let (say, tell) = async_channel::unbounded();
    thread::Builder::new().name("sesión".into()).spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let result = runtime
            .map_err(Into::into)
            .and_then(|r| r.block_on(talk(&repo, &branch, model, asked, &say)));
        let _ = say.send_blocking(Tell::Closed(result.err().map(|e| format!("{e:#}"))));
    })?;
    Ok(Link { place, ask, tell })
}

fn current_branch(repo: &Path) -> Result<String> {
    let args = ["symbolic-ref", "--short", "HEAD"];
    let output = Command::new("git").arg("-C").arg(repo).args(args).output()?;
    ensure!(output.status.success(), "{} no tiene una rama activa", repo.display());
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

async fn talk(
    repo: &Path,
    branch: &str,
    model: Option<String>,
    asked: Receiver<Ask>,
    say: &Sender<Tell>,
) -> Result<()> {
    let tools = Tools::detect()?;
    let id = format!("sesion-{}", std::process::id());
    let git = git::Repo::open(repo, branch).await?;
    let base = git.head_of(branch).await?;
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let data = data.unwrap_or_else(|| tools.home.join(".local/share"));
    let path = data.join("stardust/sesiones").join(&id);
    tokio::fs::create_dir_all(path.parent().expect("tiene directorio")).await?;
    let worktree =
        git.prepare(&path, &format!("stardust/{id}"), std::slice::from_ref(&base)).await?;
    eprintln!("worktree: {}", path.display());

    let request = SessionRequest {
        name: id,
        engine: Engine { backend: Backend::Claude, model },
        repo: repo.to_owned(),
        worktree: path,
        memory_mb: MEMORY_MB,
    };
    let (input, inputs) = mpsc::channel(8);
    let (events, mut happened) = mpsc::channel(256);
    let agent = session::run(&tools, request, inputs, events);
    let forward = async {
        // Al cerrarse la ventana se cierra también la entrada del agente.
        while let Ok(ask) = asked.recv().await {
            let message = match ask {
                Ask::Message(text) => Input::Message(text),
                Ask::Interrupt => Input::Interrupt,
            };
            if input.send(message).await.is_err() {
                break;
            }
        }
        drop(input);
    };
    let listen = async {
        while let Some(event) = happened.recv().await {
            let ended = matches!(event, SessionEvent::TurnEnded { .. });
            let _ = say.send(translate(event)).await;
            if ended {
                // Entre turnos el agente no escribe: se guarda y se enseña lo que haya cambiado.
                let changes = async {
                    let saved = git.commit(&worktree, "Sesión de Stardust").await?;
                    let (text, _) = git.diff(&base, &saved.commit, MAX_DIFF).await?;
                    let files = git.diff_stat(&base, &saved.commit).await?.files as usize;
                    anyhow::Ok(Tell::Diff { files, text })
                };
                match changes.await {
                    Ok(diff) => _ = say.send(diff).await,
                    Err(e) => eprintln!("no se pudieron leer los cambios: {e:#}"),
                }
            }
        }
    };
    let ((), (), result) = tokio::join!(forward, listen, agent);
    result
}

fn translate(event: SessionEvent) -> Tell {
    match event {
        SessionEvent::Model(model) => Tell::Model(model),
        SessionEvent::Text(text) => Tell::Text(text),
        SessionEvent::Step { id, tool, detail } => Tell::Step { id, tool, detail },
        SessionEvent::StepEnded { id, failed } => Tell::StepEnded { id, failed },
        SessionEvent::TurnEnded { cost_usd, error } => Tell::TurnEnded { cost_usd, error },
    }
}
