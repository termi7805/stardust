#![allow(dead_code)]

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, ensure};
use stardust_core::Problem;
use stardust_system::files;

use crate::{accounts::Mount, problem::Because};

pub const GIT_PARTS: &[&str] =
    &["HEAD", "objects", "refs", "packed-refs", "reftable", "shallow", "info"];

pub fn validate_run_name(name: &str) -> Result<()> {
    let valid = (1..=150).contains(&name.len())
        && name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    ensure!(valid, Problem::BadRunName { name: name.into() });
    Ok(())
}

pub fn tree_of(git_dir: &Path) -> PathBuf {
    fs::read_to_string(git_dir.join("gitdir")).unwrap_or_default().trim_end().into()
}

pub fn protect_git(common: &Path, git_dir: &Path) -> Result<Vec<PathBuf>> {
    let commondir = common.join("commondir");
    if commondir.symlink_metadata().is_err() {
        fs::write(&commondir, ".\n")
            .because(Problem::CannotCreate { path: (&commondir).into() })?;
    }
    let hooks = common.join("hooks");
    fs::create_dir_all(&hooks).because(Problem::CannotCreate { path: (&hooks).into() })?;
    let mut found = vec![];
    if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
        found = entries.map(|entry| Ok(entry?.path())).collect::<Result<_>>()?;
    }
    for dir in [common, git_dir] {
        let config = dir.join("config.worktree");
        if config.symlink_metadata().is_err() {
            fs::write(&config, "").because(Problem::CannotCreate { path: (&config).into() })?;
        }
    }
    for name in ["commondir", "hooks", "modules", "config", "config.worktree", "worktrees"] {
        let path = common.join(name);
        let linked = path.symlink_metadata().is_ok_and(|m| m.is_symlink());
        ensure!(!linked, Problem::LinkedGitFile { path: path.into() });
    }
    let own = fs::read_to_string(&commondir)
        .because(Problem::CannotRead { path: (&commondir).into() })?;
    ensure!(own.trim_end() == ".", Problem::LinkedGitFile { path: commondir.into() });
    Ok(found)
}

#[derive(Clone, Debug)]
pub struct StagedLiveAccount {
    pub live: LiveAccount,
    pub fixed_paths: Vec<PathBuf>,
    pub live_rw_dirs: Vec<PathBuf>,
    pub live_rw_files: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
struct SessionFile {
    rel: PathBuf,
    live: PathBuf,
    staged: PathBuf,
}

#[derive(Debug)]
struct LiveShared {
    source: PathBuf,
    sessions: Vec<SessionFile>,
    last: Mutex<HashMap<PathBuf, Vec<u8>>>,
    stop: (Mutex<bool>, Condvar),
    watcher: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone, Debug)]
pub struct LiveAccount {
    shared: Arc<LiveShared>,
}

const MAX_SESSION_FILE: u64 = 16 << 20;
const SYNC_LOCK_WAIT: Duration = Duration::from_secs(5);
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

impl LiveAccount {
    pub fn stage(
        home: &Path,
        account: &Mount,
        mut link_dir: impl FnMut(&Path, &Path) -> Result<()>,
    ) -> Result<StagedLiveAccount> {
        let staged_root = home.join(account.target);
        files::private_folder(&staged_root).because(Problem::SandboxFiles)?;

        for rel in account.own {
            let dir = staged_root.join(rel);
            files::private_folder(&dir).because(Problem::SandboxFiles)?;
        }

        let mut fixed_paths = Vec::with_capacity(account.fixed.len());
        for (rel, content) in account.fixed {
            let path = staged_root.join(rel);
            if let Some(parent) = path.parent() {
                files::private_folder(parent).because(Problem::SandboxFiles)?;
            }
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            files::private_file(&mut opts);
            let mut file = opts.open(&path).because(Problem::SandboxFiles)?;
            file.write_all(content.as_bytes()).because(Problem::SandboxFiles)?;
            let _ = files::read_only(&file);
            fixed_paths.push(path);
        }

        let mut sessions = Vec::new();
        let mut initial_map = HashMap::new();
        let mut live_rw_dirs = Vec::new();
        let mut live_rw_files = Vec::new();

        for rel_str in account.sessions {
            let rel = PathBuf::from(rel_str);
            ensure!(is_safe_relative(&rel), Problem::AccountAltered { path: rel.into() });
            let live_path = account.source.join(&rel);
            let staged_path = staged_root.join(&rel);
            if let Some(parent) = staged_path.parent() {
                files::private_folder(parent).because(Problem::SandboxFiles)?;
            }
            match fs::symlink_metadata(&live_path) {
                Ok(meta) => {
                    ensure!(!meta.is_symlink(), Problem::AccountAltered { path: live_path.into() });
                    if meta.is_dir() {
                        link_dir(&staged_path, &live_path)?;
                        live_rw_dirs.push(live_path);
                    } else if meta.is_file() {
                        let initial_bytes = fs::read(&live_path).because(Problem::SandboxFiles)?;
                        if fs::hard_link(&live_path, &staged_path).is_err() {
                            let mut opts = OpenOptions::new();
                            opts.write(true).create(true).truncate(true);
                            files::private_file(&mut opts);
                            let mut file =
                                opts.open(&staged_path).because(Problem::SandboxFiles)?;
                            file.write_all(&initial_bytes).because(Problem::SandboxFiles)?;
                        }
                        initial_map.insert(rel.clone(), initial_bytes);
                        live_rw_files.push(live_path.clone());
                        sessions.push(SessionFile { rel, live: live_path, staged: staged_path });
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    sessions.push(SessionFile { rel, live: live_path, staged: staged_path });
                }
                Err(e) => return Err(e).because(Problem::SandboxFiles),
            }
        }

        let live = Self {
            shared: Arc::new(LiveShared {
                source: account.source.clone(),
                sessions,
                last: Mutex::new(initial_map),
                stop: (Mutex::new(false), Condvar::new()),
                watcher: Mutex::new(None),
            }),
        };
        Ok(StagedLiveAccount { live, fixed_paths, live_rw_dirs, live_rw_files })
    }

    pub fn start_watcher(&self) {
        self.start_watcher_every(WATCH_INTERVAL);
    }

    fn start_watcher_every(&self, interval: Duration) {
        if self.shared.sessions.is_empty() {
            return;
        }
        let mut slot = self.shared.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        if let Ok(handle) =
            std::thread::Builder::new().name("stardust-account-sync".into()).spawn(move || {
                let (lock, cvar) = &shared.stop;
                let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*stopped {
                    let (guard, _) =
                        cvar.wait_timeout(stopped, interval).unwrap_or_else(|e| e.into_inner());
                    stopped = guard;
                    if *stopped {
                        break;
                    }
                    drop(stopped);
                    let _ = sync_once(&shared);
                    stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
                }
            })
        {
            *slot = Some(handle);
        }
    }

    pub fn stop_watcher(&self) {
        let (lock, cvar) = &self.shared.stop;
        {
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            cvar.notify_all();
        }
        let handle = self.shared.watcher.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    pub fn sync_sessions(&self) -> Result<()> {
        self.stop_watcher();
        sync_once(&self.shared)
    }
}

fn read_regular(path: &Path) -> Result<Option<(Vec<u8>, SystemTime, fs::Metadata)>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).because(Problem::SandboxFiles),
    };
    if meta.is_symlink() || !meta.is_file() || meta.len() > MAX_SESSION_FILE {
        return Ok(None);
    }
    let bytes = fs::read(path).because(Problem::SandboxFiles)?;
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Ok(Some((bytes, mtime, meta)))
}

fn write_atomic_private(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest.parent().because(Problem::SandboxFiles)?;
    files::private_folder(parent).because(Problem::SandboxFiles)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".stardust-sync-")
        .tempfile_in(parent)
        .because(Problem::SandboxFiles)?;
    tmp.write_all(bytes).because(Problem::SandboxFiles)?;
    tmp.persist(dest).because(Problem::SandboxFiles)?;
    Ok(())
}

fn sync_once(shared: &LiveShared) -> Result<()> {
    if shared.sessions.is_empty() {
        return Ok(());
    }
    let lock_path = shared.source.with_file_name(format!(
        ".{}.sync.lock",
        shared.source.file_name().and_then(|n| n.to_str()).unwrap_or("account")
    ));
    let lock_file =
        files::private_file(OpenOptions::new().write(true).create(true).truncate(false))
            .open(&lock_path)
            .because(Problem::SandboxFiles)?;
    let started = Instant::now();
    while lock_file.try_lock().is_err() {
        ensure!(started.elapsed() < SYNC_LOCK_WAIT, Problem::SandboxFiles);
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut last = shared.last.lock().unwrap_or_else(|e| e.into_inner());
    for entry in &shared.sessions {
        let staged = read_regular(&entry.staged)?;
        let live = read_regular(&entry.live)?;
        let prev = last.get(&entry.rel).map(Vec::as_slice);

        match (staged, live) {
            (Some((s_bytes, s_mtime, s_meta)), Some((l_bytes, l_mtime, l_meta))) => {
                let same = !cfg!(windows) || s_bytes == l_bytes;
                if same && files::place(&s_meta) == files::place(&l_meta) {
                    last.insert(entry.rel.clone(), l_bytes);
                    continue;
                }
                let s_changed = prev != Some(s_bytes.as_slice());
                let l_changed = prev != Some(l_bytes.as_slice());
                match (s_changed, l_changed) {
                    (false, false) => {}
                    (false, true) => {
                        write_atomic_private(&entry.staged, &l_bytes)?;
                        last.insert(entry.rel.clone(), l_bytes);
                    }
                    (true, false) => {
                        if let Some(parent) = entry.live.parent() {
                            ensure!(
                                ensure_no_symlink_under(&shared.source, parent),
                                Problem::AccountAltered { path: entry.live.clone().into() }
                            );
                        }
                        write_atomic_private(&entry.live, &s_bytes)?;
                        last.insert(entry.rel.clone(), s_bytes);
                    }
                    (true, true) => {
                        if s_mtime >= l_mtime {
                            if let Some(parent) = entry.live.parent() {
                                ensure!(
                                    ensure_no_symlink_under(&shared.source, parent),
                                    Problem::AccountAltered { path: entry.live.clone().into() }
                                );
                            }
                            write_atomic_private(&entry.live, &s_bytes)?;
                            last.insert(entry.rel.clone(), s_bytes);
                        } else {
                            write_atomic_private(&entry.staged, &l_bytes)?;
                            last.insert(entry.rel.clone(), l_bytes);
                        }
                    }
                }
            }
            (Some((s_bytes, _, _)), None) => {
                if prev != Some(s_bytes.as_slice()) {
                    if let Some(parent) = entry.live.parent() {
                        ensure!(
                            ensure_no_symlink_under(&shared.source, parent),
                            Problem::AccountAltered { path: entry.live.clone().into() }
                        );
                    }
                    write_atomic_private(&entry.live, &s_bytes)?;
                    last.insert(entry.rel.clone(), s_bytes);
                }
            }
            (None, Some((l_bytes, _, _))) => {
                if prev != Some(l_bytes.as_slice()) {
                    write_atomic_private(&entry.staged, &l_bytes)?;
                    last.insert(entry.rel.clone(), l_bytes);
                }
            }
            (None, None) => {}
        }
    }
    Ok(())
}

impl Drop for LiveAccount {
    fn drop(&mut self) {
        if Arc::strong_count(&self.shared) == 1 {
            self.stop_watcher();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentReadGrants {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

const RECOGNIZED_PKG_CONTAINERS: &[&str] = &["node_modules", "Cellar", "libexec", "versions"];

const UNSAFE_GRANT_DIR_NAMES: &[&str] = &[
    "desktop",
    "downloads",
    "documents",
    "pictures",
    "music",
    "movies",
    "videos",
    "programs",
    "applications",
    "users",
    "home",
    "appdata",
    "roaming",
    "local",
    "library",
];

pub fn agent_read_grants(program: &Path, protected: &[&Path]) -> AgentReadGrants {
    let mut files = vec![program.to_path_buf()];
    let mut dirs = Vec::new();
    if let Some(pkg_dir) = recognized_package_dir(program)
        && is_safe_grant_dir(&pkg_dir, protected)
    {
        dirs.push(pkg_dir);
    }
    files.sort();
    files.dedup();
    dirs.sort();
    dirs.dedup();
    AgentReadGrants { files, dirs }
}

fn recognized_package_dir(program: &Path) -> Option<PathBuf> {
    let comps: Vec<Component<'_>> = program.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let Component::Normal(name) = comp else {
            continue;
        };
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !RECOGNIZED_PKG_CONTAINERS.iter().any(|c| c.eq_ignore_ascii_case(name_str)) {
            continue;
        }
        let end = if name_str.eq_ignore_ascii_case("node_modules") {
            let next_is_scope = comps.get(idx + 1).is_some_and(|c| {
                matches!(c, Component::Normal(s) if s.to_str().is_some_and(|t| t.starts_with('@')))
            });
            if next_is_scope { idx + 3 } else { idx + 2 }
        } else if name_str.eq_ignore_ascii_case("Cellar") {
            idx + 3
        } else {
            idx + 2
        };
        if end < comps.len() {
            let mut dir = PathBuf::new();
            for c in &comps[..end] {
                dir.push(c.as_os_str());
            }
            return Some(dir);
        }
    }
    None
}

pub fn is_safe_grant_dir(dir: &Path, protected: &[&Path]) -> bool {
    if dir.parent().is_none() {
        return false;
    }
    for p in protected {
        if p.starts_with(dir) || dir == *p {
            return false;
        }
    }
    if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if UNSAFE_GRANT_DIR_NAMES.contains(&lower.as_str()) {
            return false;
        }
    }
    true
}

fn is_safe_relative(path: &Path) -> bool {
    let mut non_empty = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => non_empty = true,
            _ => return false,
        }
    }
    non_empty
}

fn ensure_no_symlink_under(base: &Path, target: &Path) -> bool {
    let Ok(rel) = target.strip_prefix(base) else {
        return false;
    };
    let mut current = base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(name) = comp else {
            return false;
        };
        current.push(name);
        if let Ok(meta) = fs::symlink_metadata(&current)
            && meta.is_symlink()
        {
            return false;
        }
    }
    true
}

pub fn discover_program(
    name: &str,
    places: &[PathBuf],
    extensions: &[&str],
    fallback: &Path,
) -> PathBuf {
    for dir in places {
        for ext in extensions {
            let candidate =
                if ext.is_empty() { dir.join(name) } else { dir.join(format!("{name}{ext}")) };
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let default_ext = extensions.first().copied().unwrap_or("");
    if default_ext.is_empty() {
        fallback.join(name)
    } else {
        fallback.join(format!("{name}{default_ext}"))
    }
}

pub fn dedup_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for path in paths {
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_account_shares_only_sessions_and_never_syncs_case_variants_or_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cuentas/claude");
        let home = dir.path().join("run/home");
        fs::create_dir_all(source.join(".claude/hooks")).unwrap();
        fs::create_dir_all(source.join(".anthropic")).unwrap();
        fs::write(source.join(".claude/.credentials.json"), "OLD").unwrap();
        fs::write(source.join(".claude/settings.json"), "{}\n").unwrap();

        let mount = Mount {
            source: source.clone(),
            target: ".stardust",
            sessions: &[".claude/.credentials.json", ".anthropic"],
            own: &[".claude/hooks", ".claude/projects"],
            fixed: &[(".claude/settings.json", "{}\n")],
        };
        let staged = LiveAccount::stage(&home, &mount, |link, target| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, link)?;
            #[cfg(not(unix))]
            fs::create_dir_all(link)?;
            let _ = target;
            Ok(())
        })
        .unwrap();
        assert_eq!(staged.fixed_paths, [home.join(".stardust/.claude/settings.json")]);
        assert_eq!(staged.live_rw_dirs, [source.join(".anthropic")]);
        assert_eq!(staged.live_rw_files, [source.join(".claude/.credentials.json")]);

        fs::write(home.join(".stardust/.claude/.credentials.json"), "INPLACE").unwrap();
        assert_eq!(
            fs::read_to_string(source.join(".claude/.credentials.json")).unwrap(),
            "INPLACE"
        );

        fs::write(home.join(".stardust/.claude/new"), "ROTATED").unwrap();
        fs::rename(
            home.join(".stardust/.claude/new"),
            home.join(".stardust/.claude/.credentials.json"),
        )
        .unwrap();

        fs::create_dir_all(home.join(".stardust/.claude/Hooks")).unwrap();
        fs::write(home.join(".stardust/.claude/Hooks/evil"), "bad").unwrap();
        fs::write(home.join(".stardust/.claude/hooks/evil"), "bad").unwrap();
        fs::write(home.join(".stardust/.claude/extra"), "ignored").unwrap();

        staged.live.sync_sessions().unwrap();
        assert_eq!(
            fs::read_to_string(source.join(".claude/.credentials.json")).unwrap(),
            "ROTATED"
        );
        assert!(!source.join(".claude/hooks/evil").exists());
        let mut kept: Vec<_> = fs::read_dir(source.join(".claude"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, [".credentials.json", "hooks", "settings.json"]);
        assert_eq!(fs::read_to_string(source.join(".claude/settings.json")).unwrap(), "{}\n");
    }

    #[test]
    fn live_account_two_sessions_pull_renewed_tokens_avoid_rollback_resolve_conflicts_and_join_watcher()
     {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cuentas/claude");
        let home_a = dir.path().join("run-a/home");
        let home_b = dir.path().join("run-b/home");
        fs::create_dir_all(source.join(".claude")).unwrap();
        let live_cred = source.join(".claude/.credentials.json");
        fs::write(&live_cred, "T0").unwrap();

        let mount = Mount {
            source: source.clone(),
            target: ".stardust",
            sessions: &[".claude/.credentials.json"],
            own: &[],
            fixed: &[],
        };
        let stage_one = |home: &Path| {
            LiveAccount::stage(home, &mount, |link, target| {
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, link)?;
                #[cfg(not(unix))]
                fs::create_dir_all(link)?;
                let _ = target;
                Ok(())
            })
            .unwrap()
        };
        let a = stage_one(&home_a);
        let b = stage_one(&home_b);
        let cred_a = home_a.join(".stardust/.claude/.credentials.json");
        let cred_b = home_b.join(".stardust/.claude/.credentials.json");

        a.live.start_watcher_every(Duration::from_millis(20));
        b.live.start_watcher_every(Duration::from_millis(20));

        let tmp_a = home_a.join(".stardust/.claude/.new-a");
        fs::write(&tmp_a, "T1").unwrap();
        fs::rename(&tmp_a, &cred_a).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while fs::read_to_string(&cred_b).unwrap() != "T1" {
            assert!(Instant::now() < deadline, "session B did not pull T1");
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(fs::read_to_string(&live_cred).unwrap(), "T1");

        let tmp_a2 = home_a.join(".stardust/.claude/.new-a2");
        fs::write(&tmp_a2, "T2").unwrap();
        fs::rename(&tmp_a2, &cred_a).unwrap();
        a.live.sync_sessions().unwrap();
        assert_eq!(fs::read_to_string(&live_cred).unwrap(), "T2");
        assert!(a.live.shared.watcher.lock().unwrap().is_none());

        b.live.sync_sessions().unwrap();
        assert!(b.live.shared.watcher.lock().unwrap().is_none());
        assert_eq!(fs::read_to_string(&live_cred).unwrap(), "T2");
        assert_eq!(fs::read_to_string(&cred_b).unwrap(), "T2");

        let c = stage_one(&dir.path().join("run-c/home"));
        let d = stage_one(&dir.path().join("run-d/home"));
        let cred_c = dir.path().join("run-c/home/.stardust/.claude/.credentials.json");
        let cred_d = dir.path().join("run-d/home/.stardust/.claude/.credentials.json");

        let tmp_c = cred_c.with_file_name(".new-c");
        fs::write(&tmp_c, "OLDER_C").unwrap();
        fs::rename(&tmp_c, &cred_c).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let tmp_d = cred_d.with_file_name(".new-d");
        fs::write(&tmp_d, "NEWER_D").unwrap();
        fs::rename(&tmp_d, &cred_d).unwrap();

        d.live.sync_sessions().unwrap();
        assert_eq!(fs::read_to_string(&live_cred).unwrap(), "NEWER_D");
        c.live.sync_sessions().unwrap();
        assert_eq!(fs::read_to_string(&live_cred).unwrap(), "NEWER_D");
        assert_eq!(fs::read_to_string(&cred_c).unwrap(), "NEWER_D");
    }

    #[test]
    fn agent_read_grants_never_opens_downloads_desktop_or_profile() {
        let protected = [
            Path::new("/Users/ada"),
            Path::new("/Users/ada/Library/Application Support"),
            Path::new("/Users/ada/Library/Application Support/stardust/cuentas"),
        ];
        for bare in [
            "/Users/ada/Downloads/claude",
            "/Users/ada/Desktop/claude",
            "/Users/ada/claude",
            "/Users/ada/.local/bin/claude",
        ] {
            let grants = agent_read_grants(Path::new(bare), &protected);
            assert_eq!(grants.files, [PathBuf::from(bare)]);
            assert!(grants.dirs.is_empty(), "{bare}: {:?}", grants.dirs);
        }

        let scoped = Path::new("/Users/ada/.npm/node_modules/@anthropic-ai/claude-code/cli.js");
        let grants = agent_read_grants(scoped, &protected);
        assert_eq!(
            grants.dirs,
            [PathBuf::from("/Users/ada/.npm/node_modules/@anthropic-ai/claude-code")]
        );

        let ver = Path::new("/Users/ada/.local/share/claude/versions/2.1.0/claude");
        let grants = agent_read_grants(ver, &protected);
        assert_eq!(grants.dirs, [PathBuf::from("/Users/ada/.local/share/claude/versions/2.1.0")]);

        let brew = Path::new("/opt/homebrew/Cellar/codex/1.0.0/bin/codex");
        let grants = agent_read_grants(brew, &protected);
        assert_eq!(grants.dirs, [PathBuf::from("/opt/homebrew/Cellar/codex/1.0.0")]);
    }

    #[test]
    fn program_discovery_supports_extensions_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(second.join("claude.cmd"), "@echo off").unwrap();
        fs::write(first.join("codex.exe"), "bin").unwrap();
        fs::write(first.join("codex.cmd"), "@echo off").unwrap();

        let places = [first.clone(), second.clone()];
        let exts = [".exe", ".cmd", ".bat", ""];
        assert_eq!(discover_program("codex", &places, &exts, &second), first.join("codex.exe"));
        assert_eq!(discover_program("claude", &places, &exts, &first), second.join("claude.cmd"));
        assert_eq!(
            discover_program("missing", &places, &exts, &second),
            second.join("missing.exe")
        );
        assert_eq!(
            discover_program("missing", &places, &[""], Path::new("/usr/bin")),
            Path::new("/usr/bin/missing")
        );
    }
}
