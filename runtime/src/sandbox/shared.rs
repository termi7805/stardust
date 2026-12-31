#![allow(dead_code)]

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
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
            fs::write(&config, "")
                .because(Problem::CannotCreate { path: (&config).into() })?;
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
    initial_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct LiveAccount {
    source: PathBuf,
    sessions: Vec<SessionFile>,
    stop: Arc<AtomicBool>,
}

const MAX_SESSION_FILE: u64 = 16 << 20;
const SYNC_LOCK_WAIT: Duration = Duration::from_secs(5);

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
                            let mut file = opts.open(&staged_path).because(Problem::SandboxFiles)?;
                            file.write_all(&initial_bytes).because(Problem::SandboxFiles)?;
                        }
                        live_rw_files.push(live_path.clone());
                        sessions.push(SessionFile {
                            rel,
                            live: live_path,
                            staged: staged_path,
                            initial_bytes: Some(initial_bytes),
                        });
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    sessions.push(SessionFile {
                        rel,
                        live: live_path,
                        staged: staged_path,
                        initial_bytes: None,
                    });
                }
                Err(e) => return Err(e).because(Problem::SandboxFiles),
            }
        }

        let live = Self {
            source: account.source.clone(),
            sessions,
            stop: Arc::new(AtomicBool::new(false)),
        };
        Ok(StagedLiveAccount { live, fixed_paths, live_rw_dirs, live_rw_files })
    }

    pub fn start_watcher(&self) {
        if self.sessions.is_empty() {
            return;
        }
        let cloned = self.clone();
        let _ = std::thread::Builder::new().name("stardust-account-sync".into()).spawn(move || {
            let mut last: HashMap<PathBuf, Vec<u8>> = cloned
                .sessions
                .iter()
                .filter_map(|s| s.initial_bytes.as_ref().map(|b| (s.rel.clone(), b.clone())))
                .collect();
            while !cloned.stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                if cloned.stop.load(Ordering::Relaxed) {
                    break;
                }
                let _ = cloned.sync_sessions_with_state(&mut last);
            }
        });
    }

    pub fn stop_watcher(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn sync_sessions(&self) -> Result<()> {
        self.stop_watcher();
        let mut last: HashMap<PathBuf, Vec<u8>> = self
            .sessions
            .iter()
            .filter_map(|s| s.initial_bytes.as_ref().map(|b| (s.rel.clone(), b.clone())))
            .collect();
        self.sync_sessions_with_state(&mut last)
    }

    fn sync_sessions_with_state(&self, last: &mut HashMap<PathBuf, Vec<u8>>) -> Result<()> {
        if self.sessions.is_empty() {
            return Ok(());
        }
        let lock_path = self.source.with_file_name(format!(
            ".{}.sync.lock",
            self.source.file_name().and_then(|n| n.to_str()).unwrap_or("account")
        ));
        let lock_file = files::private_file(
            OpenOptions::new().write(true).create(true).truncate(false),
        )
        .open(&lock_path)
        .because(Problem::SandboxFiles)?;
        let started = Instant::now();
        while lock_file.try_lock().is_err() {
            ensure!(started.elapsed() < SYNC_LOCK_WAIT, Problem::SandboxFiles);
            std::thread::sleep(Duration::from_millis(25));
        }

        for entry in &self.sessions {
            let Ok(staged_meta) = fs::symlink_metadata(&entry.staged) else {
                continue;
            };
            if staged_meta.is_symlink() || !staged_meta.is_file() || staged_meta.len() > MAX_SESSION_FILE {
                continue;
            }
            if let Ok(live_meta) = fs::symlink_metadata(&entry.live) {
                if live_meta.is_symlink() || !live_meta.is_file() {
                    continue;
                }
                if files::place(&staged_meta) == files::place(&live_meta) {
                    continue;
                }
            }
            let bytes = fs::read(&entry.staged).because(Problem::SandboxFiles)?;
            if last.get(&entry.rel).is_some_and(|prev| prev == &bytes) {
                continue;
            }
            if let Some(parent) = entry.live.parent() {
                ensure!(
                    ensure_no_symlink_under(&self.source, parent),
                    Problem::AccountAltered { path: entry.live.clone().into() }
                );
                files::private_folder(parent).because(Problem::SandboxFiles)?;
            }
            let parent = entry.live.parent().unwrap_or(&self.source);
            let mut tmp = tempfile::Builder::new()
                .prefix(".stardust-sync-")
                .tempfile_in(parent)
                .because(Problem::SandboxFiles)?;
            tmp.write_all(&bytes).because(Problem::SandboxFiles)?;
            tmp.persist(&entry.live).because(Problem::SandboxFiles)?;
            last.insert(entry.rel.clone(), bytes);
        }
        Ok(())
    }
}

impl Drop for LiveAccount {
    fn drop(&mut self) {
        self.stop_watcher();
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
            let candidate = if ext.is_empty() {
                dir.join(name)
            } else {
                dir.join(format!("{name}{ext}"))
            };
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
        assert_eq!(fs::read_to_string(source.join(".claude/.credentials.json")).unwrap(), "INPLACE");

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
        assert_eq!(fs::read_to_string(source.join(".claude/.credentials.json")).unwrap(), "ROTATED");
        assert!(!source.join(".claude/hooks/evil").exists());
        assert!(!source.join(".claude/Hooks").exists());
        assert!(!source.join(".claude/extra").exists());
        assert_eq!(fs::read_to_string(source.join(".claude/settings.json")).unwrap(), "{}\n");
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
        assert_eq!(grants.dirs, [PathBuf::from("/Users/ada/.npm/node_modules/@anthropic-ai/claude-code")]);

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
        assert_eq!(discover_program("missing", &places, &exts, &second), second.join("missing.exe"));
        assert_eq!(
            discover_program("missing", &places, &[""], Path::new("/usr/bin")),
            Path::new("/usr/bin/missing")
        );
    }
}
