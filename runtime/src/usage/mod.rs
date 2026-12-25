use anyhow::Result;
use stardust_core::{Backend, Usage};

use crate::Tools;

const HOUR: u32 = 60;
const DAY: u32 = 24 * HOUR;
const MAX_WINDOWS: usize = 20;

mod antigravity;
mod claude;
mod codex;
mod opencode;

pub async fn read(backend: Backend) -> Result<Usage> {
    read_with(&Tools::detect()?, backend).await
}

pub async fn read_with(tools: &Tools, backend: Backend) -> Result<Usage> {
    match backend {
        Backend::Claude => claude::read(tools).await,
        Backend::Codex => codex::read(tools).await,
        Backend::Opencode => opencode::read(tools).await,
        Backend::Antigravity => antigravity::read(tools).await,
    }
}

fn percent(used: f64) -> Option<u16> {
    (used.is_finite() && used >= 0.).then(|| (used + 1e-6).min(f64::from(u16::MAX)) as u16)
}
