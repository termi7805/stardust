#[path = "windows/win32.rs"]
mod win32;

use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, bail, ensure};
use stardust_core::Problem;

use super::{
    Enforcement, Isolation, Quota, Stream, Tools,
    paths::PathMap,
    shared::{GIT_PARTS, ShadowAccount, protect_git, tree_of, validate_run_name},
    win_plan::{
        AclAccess, AclJournal, AclPlan, build_command_line, build_env_block,
        build_powershell_file_args, container_name, reject_unc_or_device, strip_verbatim,
    },
};
use crate::{engines::Launch, problem::Because};
use win32::{
    AppContainer, ChildIo, JobObject, ProcessHandle, apply_acl, check_no_reparse_point,
    create_junction, revert_acl, spawn_in_appcontainer,
};

const HOME_TOOLS: &[&str] = &[
    r".cargo\bin",
    r".rustup",
    r".local\bin",
    r".local\lib",
    r".local\share\claude\versions",
    r".bun\bin",
    r".deno\bin",
    r".opencode\bin",
    r".volta\bin",
    r"go\bin",
    r"scoop\shims",
];

pub const ISOLATES: bool = true;

pub const ISOLATION: Isolation = Isolation {
    memory: Enforcement::Kernel,
    tasks: Enforcement::Kernel,
    time: Enforcement::Kernel,
};

fn private_dir(tools: &Tools) -> Result<PathBuf> {
    let dir = strip_verbatim(&tools.runtime_dir.join("stardust-sandbox"));
    fs::create_dir_all(&dir).because(Problem::SandboxFiles)?;
    check_no_reparse_point(&dir)?;
    Ok(dir)
}

fn clean_path(path: &Path) -> Result<PathBuf> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    reject_unc_or_device(&canon)?;
    Ok(strip_verbatim(&canon))
}

fn revert_journal(journal: &AclJournal, journal_path: &Path) -> Result<()> {
    let mut first_err: Option<anyhow::Error> = None;
    for path in &journal.paths {
        if let Err(err) = revert_acl(path, &journal.sid)
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }
    AppContainer::delete_profile(&journal.container_name);
    let _ = fs::remove_dir_all(&journal.staging);
    if let Some(err) = first_err {
        return Err(err);
    }
    let _ = fs::remove_file(journal_path);
    Ok(())
}

pub fn cleanup_stale(tools: &Tools) -> Result<()> {
    let dir = private_dir(tools)?;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        let is_journal = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("acl-") && n.ends_with(".json"));
        if is_journal {
            if let Ok(journal) = AclJournal::read(&path) {
                let _ = revert_journal(&journal, &path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

fn windows_path_variable(home: &Path, git: &Path) -> Result<OsString> {
    let sysroot = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let sysroot = PathBuf::from(sysroot);
    let tools: Vec<PathBuf> = HOME_TOOLS.iter().map(|t| home.join(t)).collect();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|p| {
            tools.iter().any(|t| p.starts_with(t))
                || p.starts_with(&sysroot)
                || p.starts_with(r"C:\Program Files")
                || p.starts_with(r"C:\Program Files (x86)")
        })
        .collect();
    if let Some(git_dir) = git.parent() {
        dirs.push(git_dir.to_path_buf());
    }
    dirs.extend([
        sysroot.join("System32"),
        sysroot.clone(),
        sysroot.join(r"System32\Wbem"),
        sysroot.join(r"System32\WindowsPowerShell\v1.0"),
        PathBuf::from(r"C:\Program Files\Git\cmd"),
        PathBuf::from(r"C:\Program Files\nodejs"),
    ]);
    let mut seen = HashSet::new();
    dirs.retain(|p| seen.insert(p.to_string_lossy().to_ascii_lowercase()));
    Ok(std::env::join_paths(dirs)?)
}

pub struct Sandbox {
    tools: Tools,
    container_name: String,
    quota: Quota,
    staging: PathBuf,
    journal_path: PathBuf,
    paths: PathMap,
    acl: AclPlan,
    env: BTreeMap<String, OsString>,
    chdir: Option<PathBuf>,
    network: bool,
    account: Option<ShadowAccount>,
    inline_scripts: u64,
}

impl Sandbox {
    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        validate_run_name(name)?;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let base = clean_path(&private_dir(tools)?)?;
        let staging = base.join(format!("{name}-{pid}-{seq}"));
        for sub in ["", "home", "tmp", "files", "git", "appdata", "localappdata"] {
            let dir = if sub.is_empty() { staging.clone() } else { staging.join(sub) };
            fs::create_dir_all(&dir).because(Problem::SandboxFiles)?;
        }
        let journal_path = base.join(format!("acl-{name}-{pid}-{seq}.json"));
        let paths = PathMap::direct(staging.clone());
        let mut acl = AclPlan::default();
        acl.add_traverse_ancestors(&staging);
        acl.grant(staging.clone(), AclAccess::ReadWrite, true);
        acl.deny_write(staging.join("files"), true);
        acl.deny_write(staging.join("git"), true);

        let sysroot = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let comspec = PathBuf::from(&sysroot).join(r"System32\cmd.exe");
        let mut env = BTreeMap::new();
        for (key, value) in [
            ("SYSTEMROOT", sysroot.clone()),
            ("WINDIR", sysroot),
            ("COMSPEC", comspec.into_os_string()),
            ("PATHEXT", OsString::from(".COM;.EXE;.BAT;.CMD")),
            ("HOME", paths.home().as_os_str().to_owned()),
            ("USERPROFILE", paths.home().as_os_str().to_owned()),
            ("APPDATA", staging.join("appdata").into_os_string()),
            ("LOCALAPPDATA", staging.join("localappdata").into_os_string()),
            ("TMP", paths.temp().as_os_str().to_owned()),
            ("TEMP", paths.temp().as_os_str().to_owned()),
            ("TMPDIR", paths.temp().as_os_str().to_owned()),
            ("TERM", OsString::from("dumb")),
            ("GIT_OPTIONAL_LOCKS", OsString::from("0")),
            ("GIT_TERMINAL_PROMPT", OsString::from("0")),
            ("STARDOME_AGENT", OsString::from("1")),
        ] {
            env.insert(key.into(), value);
        }
        let git_path = windows_path_variable(&tools.home, &tools.git)?;
        env.insert("PATH".into(), git_path);

        Ok(Self {
            tools: tools.clone(),
            container_name: container_name(name, pid, seq),
            quota,
            staging,
            journal_path,
            paths,
            acl,
            env,
            chdir: None,
            network: false,
            account: None,
            inline_scripts: 0,
        })
    }

    pub fn home(&self) -> &Path {
        self.paths.home()
    }

    pub fn env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.env.insert(key.into(), value.as_ref().to_owned());
    }

    pub fn chdir(&mut self, path: &Path) {
        self.chdir = Some(strip_verbatim(path));
    }

    pub fn allow_read(&mut self, path: &Path) -> Result<()> {
        let p = clean_path(path)?;
        check_no_reparse_point(&p)?;
        self.acl.add_traverse_ancestors(&p);
        self.acl.grant(p, AclAccess::ReadOnly, true);
        Ok(())
    }

    pub fn keep(&mut self, own: &Path, home_relative: &Path) -> Result<()> {
        let own = clean_path(own)?;
        check_no_reparse_point(&own)?;
        let link = self.paths.home_target(home_relative);
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        }
        if link.symlink_metadata().is_ok() {
            if link.is_dir() {
                fs::remove_dir_all(&link).because(Problem::SandboxFiles)?;
            } else {
                fs::remove_file(&link).because(Problem::SandboxFiles)?;
            }
        }
        create_junction(&link, &own)?;
        self.acl.add_traverse_ancestors(&own);
        self.acl.grant(own, AclAccess::ReadWrite, true);
        Ok(())
    }

    pub fn stage_file(&mut self, name: &str, content: &[u8]) -> Result<PathBuf> {
        let target = if name == super::paths::SCRIPT_NAME {
            self.paths.staged_file("orden.ps1")
        } else {
            self.paths.staged_file(name)
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target)
            .because(Problem::SandboxFiles)?;
        file.write_all(content).because(Problem::SandboxFiles)?;
        self.acl.deny_write(target.clone(), false);
        Ok(target)
    }

    pub fn expose_read_only(&mut self, real: &Path, virtual_path: &Path) -> Result<PathBuf> {
        let real = clean_path(real)?;
        check_no_reparse_point(&real)?;
        let target = self.paths.read_only_target(&real, virtual_path);
        self.acl.add_traverse_ancestors(&real);
        self.acl.grant(real, AclAccess::ReadOnly, true);
        Ok(target)
    }

    pub fn hide_file(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }

    pub fn shell_file(&self, script: &Path) -> Vec<OsString> {
        build_powershell_file_args(&self.tools.shell, script)
    }

    pub fn shell_script(&self, script: &str, program: &Path, args: &[String]) -> Vec<OsString> {
        let script_path = self.staging.join(format!("files\\inline-{}.ps1", self.inline_scripts));
        if let Some(parent) = script_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&script_path, script);
        let mut cmd = build_powershell_file_args(&self.tools.shell, &script_path);
        cmd.push(program.as_os_str().to_owned());
        cmd.extend(args.iter().map(OsString::from));
        cmd
    }

    pub fn developer(&mut self) -> Result<()> {
        self.network = true;
        let home = clean_path(&self.tools.home)?;
        for tool in HOME_TOOLS {
            let dir = home.join(tool);
            if dir.exists() && check_no_reparse_point(&dir).is_ok() {
                self.acl.add_traverse_ancestors(&dir);
                self.acl.grant(dir, AclAccess::ReadExecute, true);
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let npm = PathBuf::from(appdata).join("npm");
            if npm.is_dir() && check_no_reparse_point(&npm).is_ok() {
                self.acl.add_traverse_ancestors(&npm);
                self.acl.grant(npm, AclAccess::ReadExecute, true);
            }
        }
        if let Some(git_dir) = self.tools.git.parent().and_then(Path::parent)
            && git_dir.is_dir()
            && !git_dir.starts_with(r"C:\Program Files")
        {
            if let Ok(clean) = clean_path(git_dir) {
                self.acl.add_traverse_ancestors(&clean);
                self.acl.grant(clean, AclAccess::ReadExecute, true);
            }
        }
        if let Some(user) = std::env::var_os("USERNAME") {
            self.env("USERNAME", user);
        }
        Ok(())
    }

    pub fn publish(&mut self, _: u16) -> Result<()> {
        bail!(Problem::PublishUnavailable)
    }

    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        let program = clean_path(program)?;
        check_no_reparse_point(&program)?;
        if let Some(parent) = program.parent() {
            self.acl.add_traverse_ancestors(parent);
            self.acl.grant(parent.to_path_buf(), AclAccess::ReadExecute, true);
        }
        if let Some(account) = &launch.account {
            let (shadow, fixed_paths) = ShadowAccount::stage(self.paths.home(), account)?;
            for fixed in fixed_paths {
                self.acl.deny_write(fixed, false);
            }
            self.account = Some(shadow);
        }
        for (target, content) in &launch.files {
            let dest = self.paths.home_target(Path::new(target));
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
            }
            fs::write(&dest, content).because(Problem::SandboxFiles)?;
            self.acl.deny_write(dest, false);
        }
        let real_home = clean_path(&self.tools.home)?;
        for (key, value) in &launch.env {
            let mapped = self.paths.map_env(&real_home, key, value);
            let mapped = self.paths.map_env(&self.tools.home, key, &mapped);
            self.env(key, mapped);
        }
        Ok(())
    }

    pub async fn worktree(&mut self, repo: &Path, worktree: &Path, writable: bool) -> Result<()> {
        let repo = clean_path(repo).because(Problem::CannotOpenRepository)?;
        let common = clean_path(&crate::git::common_dir(&repo).await?)?;
        let worktree = clean_path(worktree).because(Problem::CannotOpenWorktree)?;
        let git_dir = clean_path(
            &crate::git::git_dir_of(&common, &worktree)?.because(Problem::ForeignWorktree)?,
        )?;
        let link = worktree.join(".git");
        ensure!(link.symlink_metadata().is_ok_and(|m| m.is_file()), Problem::BadGitFile);
        for p in [&repo, &common, &worktree, &git_dir, &link] {
            check_no_reparse_point(p)?;
        }
        let home = clean_path(&self.tools.home)?;
        let runtime = clean_path(&self.tools.runtime_dir)?;
        let accounts = clean_path(&self.tools.accounts)?;
        for path in [&repo, &common, &worktree] {
            ensure!(!home.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts.starts_with(path), Problem::HoldsRuntimeDir);
        }
        ensure!(
            !repo.starts_with(&worktree) && !common.starts_with(&worktree),
            Problem::HoldsRepository { path: worktree.into() }
        );

        let shadow_common = self.staging.join(r"git\common");
        let shadow_git = self.staging.join(r"git\worktree");
        fs::create_dir_all(&shadow_common).because(Problem::SandboxFiles)?;
        fs::create_dir_all(&shadow_git).because(Problem::SandboxFiles)?;

        for part in GIT_PARTS {
            let src = common.join(part);
            if src.exists() {
                check_no_reparse_point(&src)?;
                if src.is_dir() {
                    self.acl.add_traverse_ancestors(&src);
                    self.acl.grant(src.clone(), AclAccess::ReadOnly, true);
                    create_junction(&shadow_common.join(part), &src)?;
                } else {
                    fs::copy(&src, shadow_common.join(part)).because(Problem::SandboxFiles)?;
                }
            }
        }
        for (src, dst) in [
            (common.join("config"), shadow_common.join("config")),
            (common.join("config.worktree"), shadow_common.join("config.worktree")),
            (git_dir.join("config.worktree"), shadow_git.join("config.worktree")),
        ] {
            if src.exists() {
                let safe = crate::git::safe_config(&src).await?;
                fs::write(&dst, safe).because(Problem::SandboxFiles)?;
            }
        }
        fs::write(shadow_git.join("commondir"), "../common\n").because(Problem::SandboxFiles)?;
        fs::write(shadow_git.join("gitdir"), format!("{}\n", link.display()))
            .because(Problem::SandboxFiles)?;
        for name in ["HEAD", "index"] {
            let src = git_dir.join(name);
            if src.is_file() {
                fs::copy(&src, shadow_git.join(name)).because(Problem::SandboxFiles)?;
            }
        }

        self.acl.add_traverse_ancestors(&worktree);
        if writable {
            self.acl.grant(worktree.clone(), AclAccess::ReadWrite, true);
            self.acl.deny_write(link, false);
        } else {
            self.acl.grant(worktree.clone(), AclAccess::ReadExecute, true);
        }
        self.env("GIT_DIR", &shadow_git);
        self.env("GIT_WORK_TREE", &worktree);
        self.chdir(&worktree);
        Ok(())
    }

    pub async fn checkout(&mut self, root: &Path, trees: Option<&Path>) -> Result<()> {
        let (common, git_dir, root) = crate::git::locate(root).await?;
        let (common, git_dir, root) = (clean_path(&common)?, clean_path(&git_dir)?, clean_path(&root)?);
        for p in [&root, &common, &git_dir] {
            check_no_reparse_point(p)?;
        }
        let home = clean_path(&self.tools.home)?;
        let runtime = clean_path(&self.tools.runtime_dir)?;
        let accounts = clean_path(&self.tools.accounts)?;
        for path in [&root, &common] {
            ensure!(!home.starts_with(path), Problem::HoldsHome);
            ensure!(!runtime.starts_with(path), Problem::HoldsRuntimeDir);
            ensure!(!accounts.starts_with(path), Problem::HoldsRuntimeDir);
        }
        let access = if trees.is_some() { AclAccess::ReadWrite } else { AclAccess::ReadExecute };
        for path in [&root, &common, &git_dir] {
            self.acl.add_traverse_ancestors(path);
            self.acl.grant(path.clone(), access, true);
        }
        let link = root.join(".git");
        let mut linked = vec![];
        if trees.is_some() {
            check_no_reparse_point(&link)?;
            linked = protect_git(&common, &git_dir)?;
            for name in ["commondir", "hooks", "modules", "config", "config.worktree", "worktrees"] {
                check_no_reparse_point(&common.join(name))?;
            }
        }
        for dir in linked {
            let dir = clean_path(&dir)?;
            if dir == git_dir {
                self.acl.deny_write(dir.join("commondir"), false);
                self.acl.deny_write(dir.join("gitdir"), false);
            } else if !trees.is_some_and(|trees| tree_of(&dir).starts_with(trees)) {
                self.acl.deny_write(dir, true);
            }
        }
        for name in ["commondir", "config", "config.worktree"] {
            let p = common.join(name);
            if p.exists() {
                self.acl.deny_write(p, false);
            }
        }
        for name in ["hooks", "modules"] {
            let p = common.join(name);
            if p.exists() {
                self.acl.deny_write(p, true);
            }
        }
        if git_dir != common {
            let p = git_dir.join("config.worktree");
            if p.exists() {
                self.acl.deny_write(p, false);
            }
        }
        if link.exists() {
            self.acl.deny_write(link, false);
        }
        if let Some(trees) = trees {
            fs::create_dir_all(trees).because(Problem::CannotCreate { path: trees.into() })?;
            let trees = clean_path(trees)?;
            check_no_reparse_point(&trees)?;
            self.acl.add_traverse_ancestors(&trees);
            self.acl.grant(trees, AclAccess::ReadWrite, true);
            for (key, value) in crate::git::identity(&root).await {
                self.env(key, value);
            }
        }
        self.chdir(&root);
        Ok(())
    }

    pub async fn spawn(
        self,
        program: &[OsString],
        stdin: Stream,
        stdout: Stream,
        stderr: Stream,
    ) -> Result<Running> {
        let comspec = self
            .env
            .get("COMSPEC")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        let (app, command_line) = build_command_line(program, &comspec)?;
        let env_block = build_env_block(&self.env)?;
        let cwd = self.chdir.clone().unwrap_or_else(|| self.paths.home().to_path_buf());

        let container = AppContainer::create(&self.container_name)?;
        let journal = AclJournal {
            container_name: container.name().to_owned(),
            sid: container.sid_string().to_owned(),
            staging: self.staging.clone(),
            paths: self.acl.touched_paths(),
        };
        journal.write_atomic(&self.journal_path)?;

        let ordered = self.acl.ordered_entries();
        for entry in &ordered {
            if let Err(err) = apply_acl(&entry.path, container.sid_ptr(), entry.access, entry.inherit) {
                let _ = revert_journal(&journal, &self.journal_path);
                return Err(err);
            }
        }

        let job = match JobObject::create(self.quota) {
            Ok(job) => job,
            Err(err) => {
                let _ = revert_journal(&journal, &self.journal_path);
                return Err(err);
            }
        };

        let spawned = match spawn_in_appcontainer(
            &app,
            &command_line,
            &cwd,
            &env_block,
            &container,
            &job,
            self.network,
            stdin,
            stdout,
            stderr,
        ) {
            Ok(spawned) => spawned,
            Err(err) => {
                drop(job);
                let _ = revert_journal(&journal, &self.journal_path);
                return Err(err);
            }
        };

        Ok(Running {
            child: spawned.io,
            process: Some(spawned.process),
            job: Some(job),
            _container: container,
            journal: Some(journal),
            journal_path: self.journal_path,
            account: self.account,
        })
    }
}

pub struct Running {
    pub child: ChildIo,
    process: Option<ProcessHandle>,
    job: Option<JobObject>,
    _container: AppContainer,
    journal: Option<AclJournal>,
    journal_path: PathBuf,
    account: Option<ShadowAccount>,
}

impl Running {
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        let process = self.process.take().because(Problem::SandboxFailed)?;
        let code = tokio::task::spawn_blocking(move || process.wait_exit())
            .await
            .because(Problem::SandboxDied)??;
        if self.job.as_ref().is_some_and(JobObject::hit_memory_limit) {
            return Ok(None);
        }
        Ok(code)
    }

    pub async fn finish(mut self) -> Result<()> {
        if let Some(job) = self.job.take() {
            job.terminate();
            drop(job);
        }
        if let Some(process) = self.process.take() {
            process.terminate();
            let _ = tokio::task::spawn_blocking(move || process.wait_exit()).await;
        }
        if let Some(account) = self.account.take() {
            let _ = account.sync_back();
        }
        if let Some(journal) = self.journal.take() {
            revert_journal(&journal, &self.journal_path)?;
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.terminate();
            drop(job);
        }
        if let Some(process) = self.process.take() {
            process.terminate();
        }
        if let Some(journal) = self.journal.take() {
            let _ = revert_journal(&journal, &self.journal_path);
        }
    }
}
