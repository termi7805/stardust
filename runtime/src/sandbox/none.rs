use std::{
    convert::Infallible,
    ffi::{OsStr, OsString},
    path::Path,
    process::Stdio,
};

use anyhow::{Result, bail};
use stardust_core::Problem;
use tokio::process::Child;

use super::{Quota, Tools};
use crate::engines::Launch;

pub const ISOLATES: bool = false;

pub fn cleanup_stale(_: &Tools) -> Result<()> {
    Ok(())
}

pub struct Sandbox(Infallible);

impl Sandbox {
    pub fn new(_: &Tools, _: &str, _: Quota) -> Result<Self> {
        bail!(Problem::NoIsolation)
    }

    pub fn args<A: AsRef<OsStr>>(&mut self, _: impl IntoIterator<Item = A>) {
        match self.0 {}
    }

    pub fn env(&mut self, _: &str, _: impl AsRef<OsStr>) {
        match self.0 {}
    }

    pub fn bind(&mut self, _: &str, _: &Path) {
        match self.0 {}
    }

    pub fn keep(&mut self, _: &Path, _: &Path) {
        match self.0 {}
    }

    pub fn file(&mut self, _: &[u8], _: &Path) -> Result<()> {
        match self.0 {}
    }

    pub fn developer(&mut self) -> Result<()> {
        match self.0 {}
    }

    pub fn publish(&mut self, _: u16) {
        match self.0 {}
    }

    pub fn agent(&mut self, _: &Path, _: &Launch) -> Result<()> {
        match self.0 {}
    }

    pub async fn worktree(&mut self, _: &Path, _: &Path, _: bool) -> Result<()> {
        match self.0 {}
    }

    pub async fn checkout(&mut self, _: &Path, _: Option<&Path>) -> Result<()> {
        match self.0 {}
    }

    pub async fn spawn(self, _: &[OsString], _: Stdio, _: Stdio, _: Stdio) -> Result<Running> {
        match self.0 {}
    }
}

pub struct Running {
    pub child: Child,
    never: Infallible,
}

impl Running {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        match self.never {}
    }

    pub async fn finish(self) -> Result<()> {
        match self.never {}
    }
}
