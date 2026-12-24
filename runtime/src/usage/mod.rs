//! Cuánto lleva gastado la cuenta de cada herramienta y de dónde sale. Lo dice ella misma: aquí no
//! se lee ninguna sesión ni se llama a ningún servicio con ella.

use anyhow::Result;
use stardust_core::{Backend, Usage};

use crate::Tools;

pub(crate) mod antigravity;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod opencode;

pub async fn read(backend: Backend) -> Result<Usage> {
    read_with(&Tools::detect()?, backend).await
}

/// Como [`read`], con los programas indicados. No gasta cuota.
pub async fn read_with(tools: &Tools, backend: Backend) -> Result<Usage> {
    match backend {
        Backend::Claude => claude::read(tools).await,
        Backend::Codex => codex::read(tools).await,
        Backend::Opencode => opencode::read(tools).await,
        Backend::Antigravity => antigravity::read(tools).await,
    }
}
