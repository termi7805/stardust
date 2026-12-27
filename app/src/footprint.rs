use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stardust_core::WorktreeId;
use stardust_system::files;
use stardust_texts::t;

use crate::git::{self, Listed};

const MOST_FILES: usize = 5_000;
const MOST_IGNORED: usize = 2_000;
const LARGE: u64 = 10 * 1024 * 1024;
const MOST_BYTES: u64 = 256 * 1024 * 1024;
const FOLDERS: [&str; 8] =
    [".claude", ".codex", ".opencode", ".agents", ".agent", "_agents", "_agent", ".gemini"];
const NAMES: [&str; 11] = [
    "claude.md",
    "claude.local.md",
    "agents.md",
    "agents.override.md",
    "gemini.md",
    ".mcp.json",
    "mcp_config.json",
    "opencode.json",
    "opencode.jsonc",
    "hooks.json",
    "plugin.json",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Footprint {
    pub head: Option<String>,
    pub base: String,
    files: BTreeMap<String, String>,
    staged: String,
    excludes: String,
    pub cut: bool,
}

pub fn key(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) { path.replace('\\', "/") } else { path.into_owned() }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn of_agents(path: &Path) -> bool {
    let mut parts = path.iter().map(|part| part.to_string_lossy().to_lowercase());
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    NAMES.contains(&name.as_str()) || parts.any(|part| FOLDERS.contains(&part.as_str()))
}

fn walk(root: &Path, start: PathBuf, found: &mut Vec<PathBuf>) -> bool {
    let mut pending = vec![start];
    while let Some(path) = pending.pop() {
        let Ok(meta) = fs::symlink_metadata(root.join(&path)) else { continue };
        if !meta.is_dir() {
            if found.len() == MOST_IGNORED {
                return false;
            }
            found.push(path);
            continue;
        }
        let name = path.file_name().unwrap_or_default();
        if name == "node_modules" || name == "worktrees" {
            continue;
        }
        let inside = fs::read_dir(root.join(&path)).into_iter().flatten().flatten();
        pending.extend(inside.map(|entry| path.join(entry.file_name())));
    }
    true
}

fn print(path: &Path, left: &mut u64) -> String {
    let Ok(meta) = fs::symlink_metadata(path) else { return "gone".into() };
    if meta.is_symlink() {
        let to = fs::read_link(path).unwrap_or_default();
        return format!("link {}", hex(&Sha256::digest(to.as_os_str().as_encoded_bytes())));
    }
    let stamp = || format!("{:?}", files::stamp(&meta));
    if !meta.is_file() || meta.len() > LARGE || meta.len() > *left {
        return stamp();
    }
    *left -= meta.len();
    let read = || -> io::Result<String> {
        let mut bytes = vec![];
        files::peek(path, false)?.take(LARGE).read_to_end(&mut bytes)?;
        Ok(hex(&Sha256::digest(&bytes)))
    };
    read().unwrap_or_else(|_| stamp())
}

impl Footprint {
    pub fn read(folder: &Path, base: &str) -> Result<Self, String> {
        let base = &git::commit(folder, base).ok_or_else(|| t!(findings.no_base).to_owned())?;
        let listed = Listed::read(folder, base)?;
        let mut ignored = vec![];
        let mut cut = false;
        for path in listed.ignored.into_iter().filter(|path| of_agents(path)) {
            cut |= !walk(folder, path, &mut ignored);
        }
        let mut paths: BTreeSet<_> = listed.changed.into_iter().collect();
        cut |= paths.len() > MOST_FILES;
        paths = paths.into_iter().take(MOST_FILES).chain(ignored).collect();
        let mut left = MOST_BYTES;
        let mut files = BTreeMap::new();
        for path in paths {
            let print = print(&folder.join(&path), &mut left);
            let known: &mut String = files.entry(key(&path)).or_default();
            known.push_str(&print);
        }
        let mut staged = Sha256::new();
        for (path, about) in &listed.staged {
            staged.update(format!("{}\0{about}\0", key(path)));
        }
        let excludes = listed.excludes.map(|path| print(&path, &mut left)).unwrap_or_default();
        Ok(Self {
            head: git::commit(folder, "HEAD"),
            base: base.clone(),
            files,
            staged: hex(&staged.finalize()),
            excludes,
            cut,
        })
    }

    pub fn digest(&self) -> String {
        let mut all = Sha256::new();
        for part in [&self.base, &self.staged, &self.excludes] {
            all.update(format!("{part}\0"));
        }
        for (path, print) in &self.files {
            all.update(format!("{path}\0{print}\0"));
        }
        hex(&all.finalize())
    }

    pub fn doubt(&mut self, folder: &Path, since: u64) {
        for (path, print) in &mut self.files {
            let path = folder.join(path);
            let place = if print == "gone" { path.parent() } else { Some(path.as_path()) };
            if place.and_then(changed_at).is_some_and(|at| at >= since) {
                print.clear();
            }
        }
    }

    fn differing(&self, before: Option<&Self>) -> impl Iterator<Item = String> {
        let same = move |path: &str, print: &String| {
            before.is_some_and(|before| before.files.get(path) == Some(print))
        };
        let differing = self.files.iter().filter(move |(path, print)| !same(path, print));
        differing.map(|(path, _)| path.clone())
    }
}

#[cfg(unix)]
fn changed_at(path: &Path) -> Option<u64> {
    let [.., seconds, nanos] = files::stamp(&fs::symlink_metadata(path).ok()?);
    Some(seconds as u64 * 1000 + nanos as u64 / 1_000_000)
}

#[cfg(not(unix))]
fn changed_at(path: &Path) -> Option<u64> {
    let changed = fs::symlink_metadata(path).ok()?.modified().ok()?;
    Some(changed.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    Session,
    Both,
    Before,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub apart: bool,
    pub before: usize,
    pub both: usize,
    pub unsure: bool,
    pub together: bool,
    pub excludes: bool,
    pub ignores: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub worktree: WorktreeId,
    pub apart: bool,
    pub base: String,
    start: Option<Footprint>,
    end: Option<Footprint>,
    mine: BTreeSet<String>,
    others: BTreeSet<String>,
    pub together: bool,
    unsure: bool,
    excludes: bool,
    pub open: bool,
}

impl Ledger {
    pub fn new(worktree: WorktreeId, apart: bool, base: &str) -> Self {
        Self {
            worktree,
            apart,
            base: base.to_owned(),
            start: None,
            end: None,
            mine: BTreeSet::new(),
            others: BTreeSet::new(),
            together: false,
            unsure: false,
            excludes: false,
            open: false,
        }
    }

    pub fn base_for(&self, head: Option<&str>) -> String {
        let last = self.end.as_ref().and_then(|end| end.head.as_deref());
        match head {
            Some(head) if !self.apart && (self.base.is_empty() || last == Some(&self.base)) => {
                head.to_owned()
            }
            _ => self.base.clone(),
        }
    }

    pub fn start_point(&self) -> String {
        if self.base.is_empty() { "HEAD".to_owned() } else { self.base.clone() }
    }

    pub fn begin(&mut self, start: Option<Footprint>) {
        self.open = true;
        let Some(start) = start else {
            self.unsure |= self.end.is_none();
            self.start = self.end.clone();
            return;
        };
        let known = |path: &String| start.files.contains_key(path);
        self.mine.retain(known);
        self.others.retain(known);
        let doubtful = |path: &String| start.files.get(path).is_some_and(String::is_empty);
        let others = start.differing(self.end.as_ref()).filter(|path| !doubtful(path));
        self.others.extend(others);
        self.base.clone_from(&start.base);
        self.start = Some(start);
    }

    pub fn renew(&mut self, now: Footprint) {
        let Some(end) = self.end.as_ref().filter(|_| !self.open) else {
            return self.close(now);
        };
        self.others.extend(now.differing(Some(end)));
        self.end = Some(Footprint { head: end.head.clone(), ..now });
    }

    pub fn close(&mut self, end: Footprint) {
        self.mine.extend(end.differing(self.start.as_ref()));
        let before = self.start.as_ref();
        self.excludes |= before.is_some_and(|start| start.excludes != end.excludes);
        self.base.clone_from(&end.base);
        self.end = Some(end);
        self.open = false;
    }

    pub fn only_mine(&self) -> Option<String> {
        let end = self.end.as_ref().filter(|end| !end.cut && !self.open)?;
        let is_mine = |path: &String| self.mine.contains(path) && !self.others.contains(path);
        let sure = !self.together && !self.unsure && !self.excludes;
        (sure && end.files.keys().all(is_mine)).then(|| end.digest())
    }

    pub fn whose(&self, path: &Path, alone: bool) -> Whose {
        let path = key(path);
        let known = self.end.as_ref().filter(|end| !end.cut && end.files.contains_key(&path));
        if known.is_none() || (self.apart && alone && !self.together) {
            return Whose::Session;
        }
        match (self.mine.contains(&path), self.others.contains(&path)) {
            (true, false) => Whose::Session,
            (true, true) => Whose::Both,
            (false, _) => Whose::Before,
        }
    }

    pub fn coverage<'a>(&self, findings: impl Iterator<Item = &'a Path>, alone: bool) -> Coverage {
        let files = self.end.iter().flat_map(|end| end.files.keys());
        let before = files.filter(|path| self.whose(Path::new(path), alone) == Whose::Before);
        let both = findings.filter(|path| self.whose(path, alone) == Whose::Both);
        let ignores = |path: &String| path.rsplit('/').next() == Some(".gitignore");
        Coverage {
            apart: self.apart,
            before: before.count(),
            both: both.collect::<BTreeSet<_>>().len(),
            unsure: self.end.as_ref().is_none_or(|end| end.cut)
                || (self.unsure && !(self.apart && alone)),
            together: self.together,
            excludes: self.excludes,
            ignores: self.mine.iter().any(ignores),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    fn run(repo: &Path, args: &[&str]) {
        let who = ["-c", "user.name=a", "-c", "user.email=a@a"];
        let done = Command::new("git").arg("-C").arg(repo).args(who).args(args).output().unwrap();
        assert!(done.status.success(), "{args:?}");
    }

    fn repo() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "main"]);
        fs::write(dir.path().join(".gitignore"), "*.log\n.claude/\n").unwrap();
        fs::write(dir.path().join("a"), "a\n").unwrap();
        run(dir.path(), &["add", "-A"]);
        run(dir.path(), &["commit", "-q", "-m", "x"]);
        dir
    }

    fn look(repo: &TempDir) -> Footprint {
        Footprint::read(repo.path(), "HEAD").unwrap()
    }

    #[test]
    fn the_same_content_leaves_the_same_footprint() {
        let repo = repo();
        let at = |name: &str| repo.path().join(name);
        let clean = look(&repo);
        assert!(clean.files.is_empty() && clean.base.len() >= 40);
        fs::write(at("a"), "b\n").unwrap();
        fs::write(at("ñ b"), "new\n").unwrap();
        let changed = look(&repo);
        assert_eq!(changed.files.keys().collect::<Vec<_>>(), ["a", "ñ b"]);
        assert_ne!(changed.digest(), clean.digest());
        fs::write(at("a"), "c\n").unwrap();
        assert_ne!(look(&repo).digest(), changed.digest());
        fs::write(at("a"), "b\n").unwrap();
        run(repo.path(), &["add", "a"]);
        assert_eq!(look(&repo).digest(), changed.digest(), "preparado, pero igual");
        fs::write(at("a"), "a\n").unwrap();
        assert_ne!(look(&repo).staged, changed.staged, "lo preparado es otra cosa");
        run(repo.path(), &["add", "a"]);
        fs::write(at("a"), "b\n").unwrap();
        run(repo.path(), &["commit", "-q", "-am", "agent"]);
        let since = Footprint::read(repo.path(), &clean.base).unwrap();
        assert_eq!(since.digest(), changed.digest(), "un commit no esconde el cambio");
    }

    #[test]
    fn ignored_files_only_count_if_they_are_of_agents() {
        let repo = repo();
        let clean = look(&repo);
        fs::write(repo.path().join("x.log"), "x").unwrap();
        assert_eq!(look(&repo), clean);
        fs::create_dir_all(repo.path().join(".claude/worktrees/w")).unwrap();
        fs::write(repo.path().join(".claude/worktrees/w/b"), "x").unwrap();
        fs::write(repo.path().join(".claude/settings.local.json"), "{}").unwrap();
        let files = look(&repo).files;
        assert_eq!(files.keys().collect::<Vec<_>>(), [".claude/settings.local.json"]);
        assert!(Footprint::read(repo.path(), "nothing").is_err());
    }

    fn footprint(files: &[(&str, &str)]) -> Footprint {
        let files = files.iter().map(|(path, print)| (path.to_string(), print.to_string()));
        let (head, base) = (Some("c0".into()), "c0".into());
        Footprint { head, base, files: files.collect(), ..Footprint::default() }
    }

    #[test]
    fn each_file_is_of_whoever_changed_it() {
        use Whose::*;
        let mut ledger = Ledger::new(WorktreeId(1), false, "");
        ledger.begin(Some(footprint(&[("person", "1"), ("both", "1"), ("early", "")])));
        ledger.close(footprint(&[("person", "1"), ("both", "2"), ("agent", "1"), ("early", "3")]));
        let whose = |ledger: &Ledger| {
            ["person", "both", "agent", "early", "unknown"]
                .map(|path| ledger.whose(Path::new(path), true))
        };
        assert_eq!(whose(&ledger), [Before, Both, Session, Session, Session]);
        let again = [("person", "1"), ("both", "2"), ("agent", "9"), ("early", "3")];
        ledger.begin(Some(footprint(&again)));
        ledger.close(footprint(&again));
        assert_eq!(whose(&ledger), [Before, Both, Both, Session, Session]);
        ledger.renew(footprint(&[("agent", "9"), ("early", "4"), ("late", "1")]));
        assert_eq!(whose(&ledger)[2..4], [Both, Both]);
        assert_eq!(ledger.whose(Path::new("late"), true), Before, "ha cambiado después");
        ledger.begin(None);
        ledger.close(footprint(&again));
        assert!(!ledger.coverage([].into_iter(), true).unsure, "se sabe cómo acabó el anterior");
        let mut blind = Ledger::new(WorktreeId(1), false, "");
        blind.begin(None);
        blind.close(footprint(&again));
        assert!(blind.coverage([].into_iter(), true).unsure);
        assert_eq!(blind.whose(Path::new("person"), true), Session);
    }

    #[test]
    fn a_worktree_of_its_own_shows_everything_until_it_is_shared() {
        let mut ledger = Ledger::new(WorktreeId(1), true, "c0");
        ledger.begin(Some(footprint(&[("before", "1")])));
        ledger.close(footprint(&[("before", "1"), ("agent", "1")]));
        assert_eq!(ledger.whose(Path::new("before"), true), Whose::Session);
        assert_eq!(ledger.whose(Path::new("before"), false), Whose::Before);
    }

    #[test]
    fn the_starting_point_only_moves_if_the_agent_did_not_commit() {
        let mut ledger = Ledger::new(WorktreeId(1), false, "");
        assert_eq!(ledger.base_for(Some("c0")), "c0");
        ledger.begin(Some(footprint(&[])));
        ledger.close(footprint(&[]));
        assert_eq!(ledger.base_for(Some("c1")), "c1", "el commit es de la persona");
        ledger.close(Footprint { head: Some("c1".into()), ..footprint(&[]) });
        assert_eq!(ledger.base_for(Some("c2")), "c0", "el agente hizo un commit");
        assert_eq!(Ledger::new(WorktreeId(1), true, "c0").base_for(Some("c9")), "c0");
    }
}
