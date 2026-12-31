use std::{
    convert::Infallible,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use stardust_core::Problem;
use tokio::process::Child;

use super::{Enforcement, Isolation, Quota, Stream, Tools};
use crate::engines::Launch;

pub const ISOLATES: bool = false;

pub const ISOLATION: Isolation =
    Isolation { memory: Enforcement::None, tasks: Enforcement::None, time: Enforcement::None };

pub fn cleanup_stale(_: &Tools) -> Result<()> {
    Ok(())
}

pub struct Sandbox(Infallible);

impl Sandbox {
    pub fn new(_: &Tools, _: &str, _: Quota) -> Result<Self> {
        bail!(Problem::NoIsolation)
    }

    pub fn home(&self) -> &Path {
        match self.0 {}
    }

    pub fn env(&mut self, _: &str, _: impl AsRef<OsStr>) {
        match self.0 {}
    }

    pub fn chdir(&mut self, _: &Path) {
        match self.0 {}
    }

    pub fn allow_read(&mut self, _: &Path) -> Result<()> {
        match self.0 {}
    }

    pub fn keep(&mut self, _: &Path, _: &Path) -> Result<()> {
        match self.0 {}
    }

    pub fn stage_file(&mut self, _: &str, _: &[u8]) -> Result<PathBuf> {
        match self.0 {}
    }

    pub fn expose_read_only(&mut self, _: &Path, _: &Path) -> Result<PathBuf> {
        match self.0 {}
    }

    pub fn hide_file(&mut self, _: &Path) -> Result<()> {
        match self.0 {}
    }

    pub fn shell_file(&self, _: &Path) -> Vec<OsString> {
        match self.0 {}
    }

    pub fn shell_script(
        &mut self,
        _: &str,
        _: &Path,
        _: &[String],
    ) -> Result<Vec<OsString>> {
        match self.0 {}
    }

    pub fn developer(&mut self) -> Result<()> {
        match self.0 {}
    }

    pub fn publish(&mut self, _: u16) -> Result<u16> {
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

    pub async fn spawn(self, _: &[OsString], _: Stream, _: Stream, _: Stream) -> Result<Running> {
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
