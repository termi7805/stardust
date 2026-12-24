//! Sesiones de Codex.

use anyhow::{Result, bail};
use serde_json::Value;
use stardust_core::Engine;

use super::{Provider, SessionEvent};
use crate::{engines::Launch, sandbox::Tools};

pub const READY: bool = false;

#[derive(Default)]
pub struct Codex {}

impl Provider for Codex {
    fn kept(&self) -> &'static [&'static str] {
        &[]
    }

    fn stays(&self) -> bool {
        false
    }

    fn launch(&self, _: &Tools, _: &Engine, _: Option<&str>) -> Result<Launch> {
        bail!("aún no está disponible")
    }

    fn message(&mut self, text: &str) -> String {
        text.into()
    }

    fn parse(&mut self, _: &Value) -> Vec<SessionEvent> {
        vec![]
    }

    fn lost(&self, _: &str) -> bool {
        false
    }
}
