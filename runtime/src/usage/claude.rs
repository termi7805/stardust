//! Lo que cuenta Claude Code de su cuenta.

use anyhow::Result;
use stardust_core::Usage;

use crate::Tools;

pub async fn read(_tools: &Tools) -> Result<Usage> {
    Ok(Usage::default())
}
