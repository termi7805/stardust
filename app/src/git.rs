use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const CONFIG: [&str; 3] =
    ["core.hooksPath=/dev/null", "core.fsmonitor=false", "core.attributesFile=/dev/null"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    New,
    Edited,
    Deleted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub branch: Option<String>,
    files: HashMap<PathBuf, Change>,
    touched: HashSet<PathBuf>,
    gone: HashMap<PathBuf, Vec<PathBuf>>,
}

impl State {
    pub fn read(repo: &Path, base: Option<&str>) -> Result<Self, String> {
        let empty = git(repo, None, &["hash-object", "-t", "tree", "/dev/null"])?;
        let empty = String::from_utf8_lossy(&empty).trim().to_owned();
        let changes = ["-z", "--no-renames", "--ignore-submodules=all"];
        let status = ["status", "--porcelain=v2", "--branch", "--untracked-files=normal"];
        let status = git(repo, Some(&empty), &[&status[..], &changes].concat())?;
        let diff = match base {
            Some(base) => {
                let diff = ["diff", "--name-status", "--no-ext-diff"];
                let since = ["--end-of-options", base, "--"];
                Some(git(repo, Some(&empty), &[&diff[..], &changes, &since].concat())?)
            }
            None => None,
        };
        Ok(Self::parse(&status, diff.as_deref()))
    }

    pub fn parse(status: &[u8], diff: Option<&[u8]>) -> Self {
        let mut state = Self::default();
        if let Some(diff) = diff {
            let mut fields = diff.split(|b| *b == 0);
            while let (Some(kind @ [_, ..]), Some(path)) = (fields.next(), fields.next()) {
                state.add(path, change(kind));
            }
        }
        for entry in status.split(|b| *b == 0) {
            let path = |skip| entry.splitn(skip + 1, |b| *b == b' ').nth(skip);
            match entry {
                [b'#', ..] => {
                    let entry = String::from_utf8_lossy(entry);
                    let head = entry.strip_prefix("# branch.head ").filter(|h| *h != "(detached)");
                    state.branch = head.map(str::to_owned).or(state.branch);
                }
                [b'?', b' ', path @ ..] => state.add(path, Change::New),
                [kind @ (b'1' | b'u'), b' ', codes @ ..] if diff.is_none() => {
                    let path = path(if *kind == b'1' { 8 } else { 10 });
                    let codes = &codes[..codes.len().min(2)];
                    state.add(path.unwrap_or_default(), change(codes));
                }
                _ => {}
            }
        }
        for (path, change) in &state.files {
            let folders = path.ancestors().skip(1);
            for folder in folders {
                if !state.touched.insert(folder.to_owned()) {
                    break;
                }
            }
            if let (Change::Deleted, Some(folder)) = (change, path.parent()) {
                state.gone.entry(folder.to_owned()).or_default().push(path.clone());
            }
        }
        state
    }

    fn add(&mut self, path: &[u8], change: Change) {
        let path = path.strip_suffix(b"/").unwrap_or(path);
        if !path.is_empty() {
            self.files.insert(OsStr::from_bytes(path).into(), change);
        }
    }

    pub fn of(&self, path: &Path) -> Option<Change> {
        self.files.get(path).copied()
    }

    pub fn is_new(&self, folder: &Path) -> bool {
        folder.ancestors().any(|folder| self.of(folder) == Some(Change::New))
    }

    pub fn touches(&self, folder: &Path) -> bool {
        self.touched.contains(folder)
    }

    pub fn gone_from(&self, folder: &Path) -> &[PathBuf] {
        self.gone.get(folder).map_or(&[], Vec::as_slice)
    }
}

fn change(codes: &[u8]) -> Change {
    match codes {
        [.., b'D'] | [b'D', b'.'] => Change::Deleted,
        [b'A', ..] => Change::New,
        _ => Change::Edited,
    }
}

fn git(repo: &Path, attributes: Option<&str>, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os().filter(|(key, _)| key.as_bytes().starts_with(b"GIT_")) {
        command.env_remove(key);
    }
    command.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    command.envs(attributes.map(|tree| ("GIT_ATTR_SOURCE", tree)));
    command.arg("--no-pager").args(CONFIG.iter().flat_map(|entry| ["-c", entry]));
    let output = command.arg("-C").arg(repo).args(args).stdin(Stdio::null()).output();
    let output = output.map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(reason.lines().next().unwrap_or_default().trim_start_matches("fatal: ").to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn run(repo: &Path, args: &[&str]) -> String {
        let who = ["-c", "user.name=a", "-c", "user.email=a@a"];
        let out = git(repo, None, &[&who[..], args].concat()).unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    fn repo() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "main"]);
        fs::create_dir_all(dir.path().join("src/hondo")).unwrap();
        for file in ["src/hondo/a b.rs", "src/borrado.rs", "igual", "src/ñ.rs"] {
            fs::write(dir.path().join(file), "x\n").unwrap();
        }
        fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        save(dir.path());
        dir
    }

    fn save(repo: &Path) {
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-q", "-m", "x"]);
    }

    fn touch(repo: &Path) {
        fs::write(repo.join("src/hondo/a b.rs"), "otro\n").unwrap();
        fs::write(repo.join("src/ñ.rs"), "otro\n").unwrap();
        fs::remove_file(repo.join("src/borrado.rs")).unwrap();
        fs::create_dir_all(repo.join("nueva/dentro")).unwrap();
        fs::write(repo.join("nueva/dentro/c"), "x").unwrap();
    }

    fn check(state: &State) {
        let of = |path: &str| state.of(Path::new(path));
        assert_eq!(of("src/hondo/a b.rs"), Some(Change::Edited));
        assert_eq!(of("src/ñ.rs"), Some(Change::Edited));
        assert_eq!(of("src/borrado.rs"), Some(Change::Deleted));
        let added = of("nueva/dentro/c") == Some(Change::New);
        assert!(added || state.is_new(Path::new("nueva/dentro")));
        assert!(!state.is_new(Path::new("src/hondo")));
        assert_eq!((of("igual"), of("src")), (None, None));
        let touches = |path: &str| state.touches(Path::new(path));
        assert!(touches("src") && touches("src/hondo") && touches("") && !touches("igual"));
        assert_eq!(state.gone_from(Path::new("src")), [PathBuf::from("src/borrado.rs")]);
        assert_eq!(state.branch.as_deref(), Some("main"));
    }

    #[test]
    fn a_checkout_shows_what_is_not_committed() {
        let dir = repo();
        let clean = State::read(dir.path(), None).unwrap();
        assert_eq!(clean, State { branch: Some("main".into()), ..State::default() });
        touch(dir.path());
        check(&State::read(dir.path(), None).unwrap());
    }

    #[test]
    fn a_worktree_shows_everything_since_its_base() {
        let dir = repo();
        let base = run(dir.path(), &["rev-parse", "HEAD"]);
        touch(dir.path());
        check(&State::read(dir.path(), Some(&base)).unwrap());
        save(dir.path());
        let saved = State::read(dir.path(), Some(&base)).unwrap();
        check(&saved);
        fs::write(dir.path().join("suelto"), "x").unwrap();
        let state = State::read(dir.path(), Some(&base)).unwrap();
        assert_eq!(state.of(Path::new("suelto")), Some(Change::New));
        assert!(State::read(dir.path(), Some("--output=x")).is_err());
    }

    #[test]
    fn a_repository_can_be_empty_detached_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(State::read(dir.path(), None).unwrap_err().contains("not a git repository"));
        run(dir.path(), &["init", "-q", "-b", "nada"]);
        assert_eq!(State::read(dir.path(), None).unwrap().branch.as_deref(), Some("nada"));
        let repo = repo();
        run(repo.path(), &["checkout", "-q", "--detach"]);
        assert_eq!(State::read(repo.path(), None).unwrap().branch, None);
    }

    #[test]
    fn looking_never_runs_what_the_repository_says() {
        let dir = repo();
        let ran = dir.path().join("ejecutado.log");
        let script = format!("touch {}; cat", ran.display());
        run(dir.path(), &["config", "filter.malo.clean", &script]);
        run(dir.path(), &["config", "core.fsmonitor", &script]);
        fs::write(dir.path().join(".gitattributes"), "* filter=malo\n").unwrap();
        touch(dir.path());
        check(&State::read(dir.path(), None).unwrap());
        check(&State::read(dir.path(), Some("HEAD")).unwrap());
        assert!(!ran.exists());
    }
}
