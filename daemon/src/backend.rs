use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::{Context, Result};
use stardust_core::{
    DiffStat, GithubRepo,
    protocol::{BackendInfo, Branch, CloneStage, ModelInfo},
};
use stardust_runtime::{
    Tools, backends, clone,
    git::{Committed, Repo, Worktree},
    github::{self, Issue, PullRequest},
    models,
    run::{self, Outcome, RunEvent, RunRequest},
    session::{self, Input, SessionEvent, SessionRequest},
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
    /// Borra las credenciales temporales de un daemon que murió de golpe. Se llama una vez, con
    /// el bloqueo de instancia única tomado y antes de lanzar nada.
    fn cleanup_stale(&self) -> Result<()>;
    /// La rama activa del checkout.
    fn current_branch(&self, repo: &Path) -> Result<String>;
    /// Comprueba el repositorio y devuelve la cabeza de la rama base.
    async fn head(&self, target: &Target) -> Result<String>;
    async fn prepare(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parents: &[String],
    ) -> Result<Worktree>;
    /// Pasa el worktree al nodo siguiente, conservando los archivos ignorados.
    async fn reuse(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parent: &str,
    ) -> Result<Worktree>;
    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        cancel: CancellationToken,
    ) -> Result<Outcome>;
    /// Mantiene una conversación hasta que se cierre `inputs`, se cancele o muera el agente.
    async fn converse(
        &self,
        request: SessionRequest,
        inputs: mpsc::Receiver<Input>,
        events: mpsc::Sender<SessionEvent>,
        cancel: CancellationToken,
    ) -> Result<()>;
    async fn commit(&self, target: &Target, wt: &Worktree, message: &str) -> Result<Committed>;
    async fn diff_stat(&self, target: &Target, from: &str, to: &str) -> Result<DiffStat>;
    async fn diff(
        &self,
        target: &Target,
        from: &str,
        to: &str,
        max_bytes: usize,
    ) -> Result<(String, bool)>;
    /// `expected_base` es el commit de la rama base del que partió el trabajo.
    async fn merge(
        &self,
        target: &Target,
        expected_base: &str,
        commit: &str,
        message: &str,
    ) -> Result<String>;
    /// Publica el commit y devuelve la URL. Repetirla tras un fallo no duplica nada.
    async fn open_pull_request(&self, target: &Target, request: PullRequest<'_>) -> Result<String>;
    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()>;
    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>>;
    async fn backends(&self) -> Vec<BackendInfo>;
    async fn models(&self, backend: stardust_core::Backend) -> Result<Vec<ModelInfo>>;
    async fn branches(&self, repo: &Path) -> Result<Vec<Branch>>;
    async fn read_issue(&self, repo: &Path, number: u64) -> Result<Issue>;
    /// Si falla o se cancela, `dest` queda como estaba.
    async fn clone_repo(
        &self,
        repo: &GithubRepo,
        dest: &Path,
        progress: &dyn Fn(CloneStage, u8),
        cancel: &CancellationToken,
    ) -> Result<()>;
    fn memory(&self) -> Memory;
}

/// Implementación sobre `stardust-runtime`.
#[derive(Default)]
pub struct RealBackend {
    /// Las operaciones que tocan refs o la lista de worktrees van de una en una en cada
    /// repositorio: git usa ficheros de bloqueo y falla en vez de esperar. Un git colgado no
    /// debe afectar a otros repositorios.
    locks: RefCell<HashMap<PathBuf, Rc<Mutex<()>>>>,
}

impl RealBackend {
    fn lock(&self, target: &Target) -> Rc<Mutex<()>> {
        self.locks.borrow_mut().entry(shared_git_dir(&target.repo)).or_default().clone()
    }
}

/// Clave de bloqueo: el directorio git común, como `git rev-parse --git-common-dir`. Lo comparten
/// los subdirectorios de un repositorio y todos sus worktrees.
fn shared_git_dir(repo: &Path) -> PathBuf {
    let repo = repo.canonicalize().unwrap_or_else(|_| repo.into());
    let Some(git_dir) = git_dir(&repo) else { return repo };
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => git_dir.join(common.trim()),
        Err(_) => git_dir,
    };
    common.canonicalize().unwrap_or(common)
}

/// Directorio git propio del checkout que contiene `repo`.
fn git_dir(repo: &Path) -> Option<PathBuf> {
    repo.ancestors().find_map(|dir| {
        let git = dir.join(".git");
        if git.is_dir() {
            return Some(git);
        }
        if let Ok(link) = fs::read_to_string(&git) {
            return Some(dir.join(link.strip_prefix("gitdir:")?.trim()));
        }
        // Repositorio sin checkout.
        (dir.join("HEAD").is_file() && dir.join("objects").is_dir()).then(|| dir.into())
    })
}

async fn open(target: &Target) -> Result<Repo> {
    Repo::open(&target.repo, &target.base).await
}

impl Backend for RealBackend {
    fn cleanup_stale(&self) -> Result<()> {
        stardust_runtime::cleanup_stale(&Tools::detect()?)
    }

    fn current_branch(&self, repo: &Path) -> Result<String> {
        let git_dir = git_dir(repo).context("no es un repositorio de git")?;
        let head = fs::read_to_string(git_dir.join("HEAD"))?;
        let branch = head.trim().strip_prefix("ref: refs/heads/");
        Ok(branch.context("el repositorio no tiene una rama activa")?.to_owned())
    }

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
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.prepare(path, branch, parents).await
    }

    async fn reuse(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parent: &str,
    ) -> Result<Worktree> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.reuse(path, branch, parent).await
    }

    async fn run(
        &self,
        request: RunRequest,
        events: mpsc::Sender<RunEvent>,
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        run::run(request, events, cancel).await
    }

    async fn converse(
        &self,
        request: SessionRequest,
        inputs: mpsc::Receiver<Input>,
        events: mpsc::Sender<SessionEvent>,
        cancel: CancellationToken,
    ) -> Result<()> {
        session::run(request, inputs, events, cancel).await
    }

    async fn commit(&self, target: &Target, wt: &Worktree, message: &str) -> Result<Committed> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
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

    async fn merge(
        &self,
        target: &Target,
        expected_base: &str,
        commit: &str,
        message: &str,
    ) -> Result<String> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.merge_into_base(&target.base, commit, message, expected_base).await
    }

    async fn open_pull_request(&self, target: &Target, request: PullRequest<'_>) -> Result<String> {
        github::open_pull_request(&target.repo, request).await
    }

    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.remove(path, branch).await
    }

    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>> {
        run::read_log(path, start, count).await
    }

    async fn backends(&self) -> Vec<BackendInfo> {
        backends::available().await
    }

    async fn models(&self, backend: stardust_core::Backend) -> Result<Vec<ModelInfo>> {
        models::list(backend).await
    }

    async fn branches(&self, repo: &Path) -> Result<Vec<Branch>> {
        Repo::branches(repo).await
    }

    async fn read_issue(&self, repo: &Path, number: u64) -> Result<Issue> {
        github::read_issue(repo, number).await
    }

    async fn clone_repo(
        &self,
        repo: &GithubRepo,
        dest: &Path,
        progress: &dyn Fn(CloneStage, u8),
        cancel: &CancellationToken,
    ) -> Result<()> {
        clone::clone(repo, dest, progress, cancel).await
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

#[test]
fn repositories_do_not_block_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = |p: &str| dir.path().join(p);
    // Sin lanzar git: su `fork` heredaría un instante los bloqueos de otras pruebas.
    let linked = "a/.git/worktrees/w";
    for sub in ["a/x/y", linked, "b/.git", "w/x", "bare/objects"] {
        fs::create_dir_all(path(sub)).unwrap();
    }
    fs::write(path(linked).join("commondir"), "../..\n").unwrap();
    fs::write(path("w/.git"), format!("gitdir: {}\n", path(linked).display())).unwrap();
    fs::write(path("bare/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::os::unix::fs::symlink(path("a/x"), path("link")).unwrap();
    let backend = RealBackend::default();
    let lock = |p: &str| backend.lock(&Target { repo: path(p), base: "main".into() });
    let a = lock("a");
    let _hung = a.try_lock().unwrap();
    for same in ["a/x/y", "w", "w/x", "link"] {
        assert!(lock(same).try_lock().is_err(), "{same} comparte refs con a");
    }
    for other in ["b", "bare", "no-existe"] {
        assert!(lock(other).try_lock().is_ok(), "{other}");
    }
    assert_eq!(shared_git_dir(&path("bare")), path("bare").canonicalize().unwrap());
}
