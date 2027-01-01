use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use anyhow::Result;
use stardust_core::{
    DeliveryState, DiffStat, GithubRepo, ModeSupport, PermissionDecision, PermissionMode, Problem,
    Snapshot, Usage,
    protocol::{BackendInfo, Branch, CloneStage, ModelInfo},
};
use stardust_review::{Author, Review, Trouble, judge};
use stardust_runtime::{
    Tools, backends, clone,
    git::{Checkout, Committed, Repo, Worktree},
    github::{self, Issue, PullRequest},
    models,
    problem::Because,
    run::{self, Outcome, RunEvent, RunRequest},
    session::{self, Input, SessionEvent, SessionRequest},
    task::{self, Output, TaskRequest},
    usage,
};
use stardust_system::{files, meter::Memory};
use tokio::{
    sync::{Mutex, mpsc},
    task::spawn_blocking,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct Target {
    pub repo: PathBuf,
    pub base: String,
}

pub trait Backend: 'static {
    fn cleanup_stale(&self) -> Result<()>;
    fn current_branch(&self, repo: &Path) -> Result<String>;
    async fn head(&self, target: &Target) -> Result<String>;
    async fn prepare(
        &self,
        target: &Target,
        path: &Path,
        branch: &str,
        parents: &[String],
    ) -> Result<Worktree>;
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
        decisions: Option<mpsc::Receiver<(String, PermissionDecision)>>,
        cancel: CancellationToken,
    ) -> Result<Outcome>;
    async fn converse(
        &self,
        request: SessionRequest,
        inputs: mpsc::Receiver<Input>,
        events: mpsc::Sender<SessionEvent>,
        cancel: CancellationToken,
    ) -> Result<()>;
    async fn perform(
        &self,
        request: TaskRequest,
        output: mpsc::Sender<Output>,
        cancel: CancellationToken,
    ) -> Result<Option<i32>>;
    async fn review(
        &self,
        repo: &Path,
        folder: &Path,
        base: &str,
        by: Option<Author>,
        cancel: &CancellationToken,
    ) -> Result<Review, Trouble>;
    async fn commit(&self, target: &Target, wt: &Worktree, message: &str) -> Result<Committed>;
    async fn diff_stat(&self, target: &Target, from: &str, to: &str) -> Result<DiffStat>;
    async fn diff(
        &self,
        target: &Target,
        from: &str,
        to: &str,
        max_bytes: usize,
    ) -> Result<(String, bool)>;
    async fn merge(
        &self,
        target: &Target,
        expected_base: &str,
        commit: &str,
        message: &str,
    ) -> Result<String>;
    async fn open_pull_request(&self, target: &Target, request: PullRequest<'_>) -> Result<String>;
    async fn pull_request_state(&self, target: &Target, url: &str) -> Result<DeliveryState>;
    async fn person(&self, target: &Target) -> Option<String>;
    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()>;
    async fn retire(&self, target: &Target, path: &Path, branch: &str) -> Result<()>;
    async fn checkout(&self, repo: &Path, branch: Option<&str>, free: bool) -> Result<Checkout>;
    async fn look(&self, repo: &Path) -> Result<Snapshot>;
    async fn read_log(&self, path: &Path, start: u64, count: u32) -> Result<Vec<String>>;
    async fn backends(&self) -> Vec<BackendInfo>;
    async fn models(&self, backend: stardust_core::Backend) -> Result<Vec<ModelInfo>>;
    async fn usage(&self, backend: stardust_core::Backend) -> Result<Usage>;
    async fn branches(&self, repo: &Path) -> Result<Vec<Branch>>;
    async fn read_issue(&self, repo: &Path, number: u64) -> Result<Issue>;
    async fn clone_repo(
        &self,
        repo: &GithubRepo,
        dest: &Path,
        progress: &dyn Fn(CloneStage, u8),
        cancel: &CancellationToken,
    ) -> Result<()>;
    async fn touched(&self, path: &Path, since: SystemTime) -> bool;
    fn memory(&self) -> Memory;
    fn isolates(&self) -> bool {
        stardust_runtime::ISOLATES
    }
    fn mode_support(&self, backend: stardust_core::Backend) -> Vec<ModeSupport> {
        match Tools::detect() {
            Ok(tools) => stardust_runtime::mode_support(&tools, backend),
            Err(_) => PermissionMode::ALL
                .into_iter()
                .map(|mode| match mode {
                    PermissionMode::Sandbox if !self.isolates() => {
                        ModeSupport::unsupported(mode, Problem::NoIsolation)
                    }
                    PermissionMode::Automatic if backend == stardust_core::Backend::Opencode => {
                        ModeSupport::unsupported(mode, Problem::OpencodeNoAutomatic)
                    }
                    _ => ModeSupport::supported(mode),
                })
                .collect(),
        }
    }
}

#[derive(Default)]
pub struct RealBackend {
    locks: RefCell<HashMap<PathBuf, Rc<Mutex<()>>>>,
}

impl RealBackend {
    fn lock(&self, target: &Target) -> Rc<Mutex<()>> {
        self.locks.borrow_mut().entry(shared_git_dir(&target.repo)).or_default().clone()
    }
}

fn shared_git_dir(repo: &Path) -> PathBuf {
    let repo = files::real(repo).unwrap_or_else(|_| repo.into());
    let Some(git_dir) = git_dir(&repo) else { return repo };
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => git_dir.join(common.trim()),
        Err(_) => git_dir,
    };
    files::real(&common).unwrap_or(common)
}

fn git_dir(repo: &Path) -> Option<PathBuf> {
    repo.ancestors().find_map(|dir| {
        let git = dir.join(".git");
        if git.is_dir() {
            return Some(git);
        }
        if let Ok(link) = fs::read_to_string(&git) {
            return Some(dir.join(link.strip_prefix("gitdir:")?.trim()));
        }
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
        let git_dir = git_dir(repo).because(Problem::NotGit)?;
        let head = fs::read_to_string(git_dir.join("HEAD"))?;
        let branch = head.trim().strip_prefix("ref: refs/heads/");
        Ok(branch.because(Problem::NoActiveBranch)?.to_owned())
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
        decisions: Option<mpsc::Receiver<(String, PermissionDecision)>>,
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        run::run_interactive(&Tools::detect()?, request, events, decisions, cancel).await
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

    async fn perform(
        &self,
        request: TaskRequest,
        output: mpsc::Sender<Output>,
        cancel: CancellationToken,
    ) -> Result<Option<i32>> {
        task::run(request, output, cancel).await
    }

    async fn review(
        &self,
        repo: &Path,
        folder: &Path,
        base: &str,
        by: Option<Author>,
        cancel: &CancellationToken,
    ) -> Result<Review, Trouble> {
        let stop = Arc::new(AtomicBool::new(false));
        let (repo, folder, base) = (repo.to_owned(), folder.to_owned(), base.to_owned());
        let asked = stop.clone();
        let mut work = spawn_blocking(move || judge(&repo, &folder, &base, by.as_ref(), &asked));
        let done = tokio::select! {
            done = &mut work => done,
            () = cancel.cancelled() => {
                stop.store(true, Ordering::Relaxed);
                work.await
            }
        };
        done.unwrap_or_else(|e| Err(Trouble::Failed(e.to_string())))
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

    async fn pull_request_state(&self, target: &Target, url: &str) -> Result<DeliveryState> {
        github::pull_request_state(&target.repo, url).await
    }

    async fn person(&self, target: &Target) -> Option<String> {
        open(target).await.ok()?.person().await
    }

    async fn retire(&self, target: &Target, path: &Path, branch: &str) -> Result<()> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.retire(path, branch).await
    }

    async fn remove(&self, target: &Target, path: &Path, branch: &str) -> Result<()> {
        let lock = self.lock(target);
        let _guard = lock.lock().await;
        open(target).await?.remove(path, branch).await
    }

    async fn checkout(&self, repo: &Path, branch: Option<&str>, free: bool) -> Result<Checkout> {
        let lock = self.lock(&Target { repo: repo.into(), base: String::new() });
        let _guard = lock.lock().await;
        Repo::checkout(repo, branch, free).await
    }

    async fn look(&self, repo: &Path) -> Result<Snapshot> {
        let lock = self.lock(&Target { repo: repo.into(), base: String::new() });
        let _guard = lock.lock().await;
        Repo::look(repo).await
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

    async fn usage(&self, backend: stardust_core::Backend) -> Result<Usage> {
        usage::read(backend).await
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

    async fn touched(&self, path: &Path, since: SystemTime) -> bool {
        run::touched(path, since).await
    }

    fn memory(&self) -> Memory {
        stardust_system::meter::memory()
    }
}

#[cfg(unix)]
#[test]
fn repositories_do_not_block_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = |p: &str| dir.path().join(p);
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
    assert_eq!(shared_git_dir(&path("bare")), files::real(&path("bare")).unwrap());
}
