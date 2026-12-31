#![allow(dead_code)]

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    bytes: Vec<u8>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct ShadowAccount {
    pub source: PathBuf,
    pub staged: PathBuf,
    pub own: Vec<PathBuf>,
    pub fixed: Vec<PathBuf>,
    initial: HashMap<PathBuf, FileStamp>,
}

const MAX_SYNC_FILE: u64 = 16 << 20;
const MAX_SYNC_FILES: usize = 512;
const SYNC_LOCK_WAIT: Duration = Duration::from_secs(5);

#[allow(dead_code)]
impl ShadowAccount {
    pub fn stage(home: &Path, account: &Mount) -> Result<(Self, Vec<PathBuf>)> {
        let staged = home.join(account.target);
        files::private_folder(&staged).because(Problem::SandboxFiles)?;
        let own: Vec<PathBuf> = account.own.iter().map(PathBuf::from).collect();
        let fixed: Vec<PathBuf> = account.fixed.iter().map(|(p, _)| PathBuf::from(p)).collect();
        let mut initial = HashMap::new();
        copy_account_tree(
            &account.source,
            &staged,
            Path::new(""),
            &own,
            &fixed,
            &mut initial,
        )?;
        for rel in &own {
            let dir = staged.join(rel);
            files::private_folder(&dir).because(Problem::SandboxFiles)?;
        }
        let mut fixed_paths = Vec::with_capacity(account.fixed.len());
        for (rel, content) in account.fixed {
            let path = staged.join(rel);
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
        Ok((
            Self { source: account.source.clone(), staged, own, fixed, initial },
            fixed_paths,
        ))
    }

    pub fn sync_back(&self) -> Result<()> {
        let lock_path = self.source.with_file_name(format!(
            ".{}.sync.lock",
            self.source.file_name().and_then(|n| n.to_str()).unwrap_or("account")
        ));
        let lock = files::private_file(
            OpenOptions::new().write(true).create(true).truncate(false),
        )
        .open(&lock_path);
        if let Ok(file) = &lock {
            let started = Instant::now();
            while file.try_lock().is_err() && started.elapsed() < SYNC_LOCK_WAIT {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        let mut count = 0usize;
        self.sync_dir(Path::new(""), &mut count)?;
        drop(lock);
        Ok(())
    }

    fn is_excluded(&self, rel: &Path) -> bool {
        self.own.iter().any(|o| rel == o || rel.starts_with(o))
            || self.fixed.iter().any(|f| rel == f || rel.starts_with(f))
    }

    fn sync_dir(&self, rel: &Path, count: &mut usize) -> Result<()> {
        let dir = self.staged.join(rel);
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(());
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let child_rel = if rel.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel.join(&name)
            };
            if self.is_excluded(&child_rel) {
                continue;
            }
            if !is_safe_relative(&child_rel) {
                continue;
            }
            let src = self.staged.join(&child_rel);
            let Ok(meta) = fs::symlink_metadata(&src) else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                self.sync_dir(&child_rel, count)?;
                continue;
            }
            if !meta.is_file() || meta.len() > MAX_SYNC_FILE {
                continue;
            }
            if *count >= MAX_SYNC_FILES {
                break;
            }
            let Ok(bytes) = fs::read(&src) else {
                continue;
            };
            let modified = meta.modified().ok();
            let unchanged = self.initial.get(&child_rel).is_some_and(|before| {
                before.len == meta.len() && before.bytes == bytes
            });
            if unchanged {
                continue;
            }
            *count += 1;
            let dest = self.source.join(&child_rel);
            if dest.symlink_metadata().is_ok_and(|m| m.is_symlink() || m.is_dir()) {
                continue;
            }
            if let Some(parent) = dest.parent() {
                if !ensure_no_symlink_under(&self.source, parent) {
                    continue;
                }
                let _ = files::private_folder(parent);
            }
            let parent = dest.parent().unwrap_or(&self.source);
            let Ok(mut tmp) = tempfile::Builder::new().prefix(".stardust-sync-").tempfile_in(parent)
            else {
                continue;
            };
            if tmp.write_all(&bytes).is_ok() {
                let _ = tmp.persist(&dest);
            }
            let _ = modified;
        }
        Ok(())
    }
}

fn copy_account_tree(
    source_root: &Path,
    staged_root: &Path,
    rel: &Path,
    own: &[PathBuf],
    fixed: &[PathBuf],
    initial: &mut HashMap<PathBuf, FileStamp>,
) -> Result<()> {
    let current = source_root.join(rel);
    let entries = match fs::read_dir(&current) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).because(Problem::SandboxFiles),
    };
    for entry in entries {
        let entry = entry.because(Problem::SandboxFiles)?;
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(entry.file_name())
        } else {
            rel.join(entry.file_name())
        };
        if own.iter().any(|o| child_rel == *o || child_rel.starts_with(o))
            || fixed.iter().any(|f| child_rel == *f || child_rel.starts_with(f))
        {
            continue;
        }
        let src = source_root.join(&child_rel);
        let meta = fs::symlink_metadata(&src).because(Problem::SandboxFiles)?;
        ensure!(!meta.is_symlink(), Problem::AccountAltered { path: src.into() });
        let dst = staged_root.join(&child_rel);
        if meta.is_dir() {
            files::private_folder(&dst).because(Problem::SandboxFiles)?;
            copy_account_tree(source_root, staged_root, &child_rel, own, fixed, initial)?;
        } else if meta.is_file() {
            if let Some(parent) = dst.parent() {
                files::private_folder(parent).because(Problem::SandboxFiles)?;
            }
            let bytes = fs::read(&src).because(Problem::SandboxFiles)?;
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            files::private_file(&mut opts);
            let mut file = opts.open(&dst).because(Problem::SandboxFiles)?;
            file.write_all(&bytes).because(Problem::SandboxFiles)?;
            initial.insert(
                child_rel,
                FileStamp { len: meta.len(), modified: meta.modified().ok(), bytes },
            );
        }
    }
    Ok(())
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
    fn shadow_account_isolates_own_and_fixed_and_syncs_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cuentas/claude");
        let home = dir.path().join("run/home");
        fs::create_dir_all(source.join(".claude/hooks")).unwrap();
        fs::write(source.join(".claude/.credentials.json"), "OLD").unwrap();
        fs::write(source.join(".claude/settings.json"), "{}\n").unwrap();

        let mount = Mount {
            source: source.clone(),
            target: ".stardust",
            own: &[".claude/hooks", ".claude/projects"],
            fixed: &[(".claude/settings.json", "{}\n")],
        };
        let (shadow, fixed) = ShadowAccount::stage(&home, &mount).unwrap();
        assert_eq!(fixed, [home.join(".stardust/.claude/settings.json")]);
        assert_eq!(
            fs::read_to_string(home.join(".stardust/.claude/.credentials.json")).unwrap(),
            "OLD"
        );

        fs::write(home.join(".stardust/.claude/.credentials.json"), "RENEWED").unwrap();
        fs::write(home.join(".stardust/.claude/hooks/evil"), "bad").unwrap();
        fs::write(home.join(".stardust/.claude/projects/chat"), "conv").unwrap();

        shadow.sync_back().unwrap();
        assert_eq!(fs::read_to_string(source.join(".claude/.credentials.json")).unwrap(), "RENEWED");
        assert!(!source.join(".claude/hooks/evil").exists());
        assert!(!source.join(".claude/projects/chat").exists());
        assert_eq!(fs::read_to_string(source.join(".claude/settings.json")).unwrap(), "{}\n");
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
        assert_eq!(discover_program("missing", &places, &[""], Path::new("/usr/bin")), Path::new("/usr/bin/missing"));
    }
}
