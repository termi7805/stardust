//! Ejecución de un nodo en sandbox. Contrato inicial; ver `docs/security.md`.

use std::path::PathBuf;

use anyhow::Result;
use stardust_core::StepStatus;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub enum Job {
    Agent { prompt: String, model: Option<String> },
    Command { run: String },
}

#[derive(Clone, Debug)]
pub struct RunRequest {
    /// Único por intento, `[a-z0-9-]`; da nombre a la unidad de systemd.
    pub name: String,
    pub job: Job,
    pub worktree: PathBuf,
    /// Raíz del repositorio original: visible en solo lectura.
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

/// Ejecuta hasta el final y devuelve el resumen que recibirán los sucesores. Al cancelar, no
/// devuelve el control hasta que no queda ningún proceso.
pub async fn run(
    request: RunRequest,
    events: mpsc::Sender<RunEvent>,
    cancel: CancellationToken,
) -> Result<String> {
    let _ = (request, events, cancel);
    todo!()
}

/// Lee `count` líneas desde `start` sin cargar el fichero entero en memoria.
pub async fn read_log(path: &std::path::Path, start: u64, count: u32) -> Result<Vec<String>> {
    let _ = (path, start, count);
    todo!()
}
