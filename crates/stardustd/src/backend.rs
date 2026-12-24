use std::path::{Path, PathBuf};

use anyhow::Result;
use stardust_core::DiffStat;
use stardust_runtime::{
    git::{Committed, Repo, Worktree},
    run::{self, RunEvent, RunRequest},
};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

/// Repositorio y rama base de un workflow.
#[derive(Clone, Debug)]
pub struct Target {
    pub repo: PathBuf,
    pub base: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub available_mb: u64,
    pub total_mb: u64,
}

/// Todo lo que el motor necesita del sistema. Los futuros se ejecutan en un `LocalSet`.
pub trait Backend: 'static {
    /// Comprueba el repositorio y devuelve la cabeza de la rama base.
    async fn head(&self, target: &Target) -> Result<String>;
    async fn prepare(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parents: &[String],
    ) -> Result<Worktree>;
    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        cancel: CancellationToken,
    ) -> Result<String>;
    async fn commit(&self, target: &Target, wt: &Worktree, message: &str) -> Result<Committed>;
    async fn diff_stat(&self, target: &Target, from: &str, to: &str) -> Result<DiffStat>;
    async fn diff(
        &self,
        target: &Target,
        from: &str,
        to: &str,
        max_bytes: usize,
    ) -> Result<(String, bool)>;
    async fn merge(&self, target: &Target, commit: &str, message: &str) -> Result<String>;
    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()>;
    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>>;
    fn memory(&self) -> Memory;
}

/// Implementación sobre `stardust-runtime`.
#[derive(Default)]
pub struct RealBackend {
    /// Las operaciones que tocan refs o la lista de worktrees van de una en una: git usa
    /// ficheros de bloqueo y falla en vez de esperar.
    git: Mutex<()>,
}

async fn open(target: &Target) -> Result<Repo> {
    Repo::open(&target.repo, &target.base).await
}

impl Backend for RealBackend {
    async fn head(&self, target: &Target) -> Result<String> {
        open(target).await?.head_of(&target.base).await
    }

    async fn prepare(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parents: &[String],
    ) -> Result<Worktree> {
        let _guard = self.git.lock().await;
        open(target).await?.prepare(path, branch, parents).await
    }

    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        cancel: CancellationToken,
    ) -> Result<String> {
        run::run(request, events, cancel).await
    }

    async fn commit(&self, target: &Target, wt: &Worktree, message: &str) -> Result<Committed> {
        let _guard = self.git.lock().await;
        open(target).await?.commit(wt, message).await
    }

    async fn diff_stat(&self, target: &Target, from: &str, to: &str) -> Result<DiffStat> {
        open(target).await?.diff_stat(from, to).await
    }

    async fn diff(
        &self,
        target: &Target,
        from: &str,
        to: &str,
        max_bytes: usize,
    ) -> Result<(String, bool)> {
        open(target).await?.diff(from, to, max_bytes).await
    }

    async fn merge(&self, target: &Target, commit: &str, message: &str) -> Result<String> {
        let _guard = self.git.lock().await;
        open(target).await?.merge_into_base(&target.base, commit, message).await
    }

    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()> {
        let _guard = self.git.lock().await;
        open(target).await?.remove(path, branch).await
    }

    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>> {
        run::read_log(path, start, count).await
    }

    /// Si `/proc/meminfo` no se puede leer, 0 disponible: no se lanza nada a ciegas.
    fn memory(&self) -> Memory {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default())
    }
}

fn parse_meminfo(text: &str) -> Memory {
    let mb = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            / 1024
    };
    Memory { available_mb: mb("MemAvailable:"), total_mb: mb("MemTotal:") }
}

#[test]
fn meminfo_is_parsed() {
    let m = parse_meminfo("MemTotal:  8020000 kB\nMemFree: 1 kB\nMemAvailable:  4096 kB\n");
    assert_eq!((m.total_mb, m.available_mb), (7832, 4));
    assert_eq!(parse_meminfo("").available_mb, 0);
}
