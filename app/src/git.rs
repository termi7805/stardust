use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::text::raw_path;

const CONFIG: [&str; 4] = [
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.attributesFile=/dev/null",
    "core.useReplaceRefs=false",
];

const MAX_DIFF: usize = 1024 * 1024;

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
        let empty = git(repo, None, &["hash-object", "-t", "tree", "--stdin"])?;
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
            self.files.insert(raw_path(path.to_vec()), change);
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

pub fn changes(repo: &Path, base: Option<&str>, file: &Path) -> Result<(String, bool), String> {
    let empty = git(repo, None, &["hash-object", "-t", "tree", "--stdin"])?;
    let empty = String::from_utf8_lossy(&empty).trim().to_owned();
    let head = || git(repo, None, &["rev-parse", "--quiet", "--verify", "HEAD"]).is_ok();
    let since = match base {
        Some(base) => base,
        None if head() => "HEAD",
        None => &empty,
    };
    let look = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames"];
    let look = look.into_iter().chain(["--src-prefix=a/", "--dst-prefix=b/", "--end-of-options"]);
    let args: Vec<&OsStr> =
        look.chain([since, "--"]).map(OsStr::new).chain([file.as_os_str()]).collect();
    let mut diff = git(repo, Some(&empty), &args)?;
    let cut = diff.len() > MAX_DIFF;
    if cut {
        let end = diff[..MAX_DIFF].iter().rposition(|b| *b == b'\n').map_or(MAX_DIFF, |at| at + 1);
        diff.truncate(end);
    }
    Ok((String::from_utf8_lossy(&diff).into_owned(), cut))
}

pub fn as_new(file: &Path, text: &str) -> (String, bool) {
    let name = file.to_string_lossy().replace('\\', "/");
    let end = if text.len() > MAX_DIFF { text.floor_char_boundary(MAX_DIFF) } else { text.len() };
    let lines: Vec<_> = text[..end].split_terminator('\n').collect();
    let mut diff = format!("diff --git a/{name} b/{name}\nnew file\n--- /dev/null\n+++ b/{name}\n");
    if !lines.is_empty() {
        diff.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    }
    lines.iter().for_each(|line| diff.extend(["+", line, "\n"]));
    (diff, end < text.len())
}

pub fn commit(repo: &Path, name: &str) -> Option<String> {
    let name = format!("{name}^{{commit}}");
    let ask = ["rev-parse", "--quiet", "--verify", "--end-of-options", &name];
    let commit = git(repo, None, &ask).ok()?;
    Some(String::from_utf8_lossy(&commit).trim().to_owned())
}

pub fn has(repo: &Path, commit: &str, file: &str) -> bool {
    git(repo, None, &["cat-file", "-e", &format!("{commit}:{file}")]).is_ok()
}

pub fn text_at(repo: &Path, commit: &str, file: &str) -> Option<String> {
    let text = git(repo, None, &["cat-file", "blob", &format!("{commit}:{file}")]).ok()?;
    String::from_utf8(text).ok()
}

#[derive(Debug, Default)]
pub struct Listed {
    pub changed: Vec<PathBuf>,
    pub staged: Vec<(PathBuf, String)>,
    pub ignored: Vec<PathBuf>,
    pub excludes: Option<PathBuf>,
}

impl Listed {
    pub fn read(repo: &Path, base: &str) -> Result<Self, String> {
        let empty = git(repo, None, &["hash-object", "-t", "tree", "--stdin"])?;
        let empty = String::from_utf8_lossy(&empty).trim().to_owned();
        let ask = |args: &[&str]| git(repo, Some(&empty), args);
        let look = ["diff", "--no-ext-diff", "--no-renames", "--ignore-submodules=all", "-z"];
        let look = |more: &[&str]| ask(&[&look[..], more].concat());
        let others = ["ls-files", "--others", "--exclude-standard", "-z"];
        let since = ["--end-of-options", base, "--"];
        let changed = look(&[&["--name-only"][..], &since].concat())?;
        let new = ask(&others)?;
        let apart = look(&["--name-only"])?;
        let staged = look(&[&["--cached", "--raw", "--no-abbrev"][..], &since].concat())?;
        let ignored = ask(&[&others[..], &["--ignored", "--directory"]].concat())?;
        let excludes = ask(&["rev-parse", "--git-path", "info/exclude"])?;
        let excludes = String::from_utf8_lossy(&excludes).trim_end_matches('\n').to_owned();
        let apart: HashSet<_> = paths(&apart).collect();
        let mut fields = staged.split(|b| *b == 0);
        let mut held = vec![];
        while let (Some(about @ [_, ..]), Some(path)) = (fields.next(), fields.next()) {
            let path = raw_path(path.to_vec());
            if apart.contains(&path) {
                held.push((path, String::from_utf8_lossy(about).into_owned()));
            }
        }
        Ok(Self {
            changed: paths(&changed).chain(paths(&new)).collect(),
            staged: held,
            ignored: paths(&ignored).collect(),
            excludes: Some(repo.join(excludes)),
        })
    }
}

fn paths(list: &[u8]) -> impl Iterator<Item = PathBuf> {
    list.split(|b| *b == 0).filter(|path| !path.is_empty()).map(|path| raw_path(path.to_vec()))
}

fn change(codes: &[u8]) -> Change {
    match codes {
        [.., b'D'] | [b'D', b'.'] => Change::Deleted,
        [b'A', ..] => Change::New,
        _ => Change::Edited,
    }
}

fn git(
    repo: &Path,
    attributes: Option<&str>,
    args: &[impl AsRef<OsStr>],
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    for (key, _) in
        std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
    {
        command.env_remove(key);
    }
    command.env("GIT_LITERAL_PATHSPECS", "1");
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
    fn the_changes_of_one_file_are_told_apart() {
        let dir = repo();
        let base = run(dir.path(), &["rev-parse", "HEAD"]);
        touch(dir.path());
        let of = |base, file: &str| changes(dir.path(), base, Path::new(file)).unwrap().0;
        for base in [None, Some(base.as_str())] {
            assert!(of(base, "src/ñ.rs").ends_with("-x\n+otro\n"));
            assert_eq!(of(base, "src/ñ.rs").matches("diff --git").count(), 1);
            assert!(of(base, "src/borrado.rs").contains("+++ /dev/null"));
            assert_eq!((of(base, "igual"), of(base, "src/*")), (String::new(), String::new()));
        }
        save(dir.path());
        assert_eq!(of(None, "src/ñ.rs"), "");
        assert!(of(Some(&base), "src/ñ.rs").contains("+otro"));
        fs::write(dir.path().join("igual"), "larga\n".repeat(MAX_DIFF / 5)).unwrap();
        let (text, cut) = changes(dir.path(), None, Path::new("igual")).unwrap();
        assert!(cut && text.len() <= MAX_DIFF && text.ends_with("+larga\n"));
        let (text, cut) = as_new(Path::new("a/b"), "uno\ndos\n");
        assert!(!cut && text.starts_with("diff --git a/a/b b/a/b\n"));
        assert!(text.ends_with("@@ -0,0 +1,2 @@\n+uno\n+dos\n"));
    }

    #[test]
    fn a_repository_can_be_empty_detached_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(State::read(dir.path(), None).unwrap_err().contains("not a git repository"));
        run(dir.path(), &["init", "-q", "-b", "nada"]);
        assert_eq!(State::read(dir.path(), None).unwrap().branch.as_deref(), Some("nada"));
        fs::write(dir.path().join("a"), "x\n").unwrap();
        run(dir.path(), &["add", "a"]);
        assert!(changes(dir.path(), None, Path::new("a")).unwrap().0.contains("+x"));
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
        fs::write(dir.path().join(".gitattributes"), "* filter=malo diff=malo\n").unwrap();
        touch(dir.path());
        check(&State::read(dir.path(), None).unwrap());
        check(&State::read(dir.path(), Some("HEAD")).unwrap());
        run(dir.path(), &["config", "diff.malo.textconv", &script]);
        run(dir.path(), &["config", "diff.external", &script]);
        assert!(changes(dir.path(), None, Path::new("src/ñ.rs")).unwrap().0.contains("+otro"));
        assert!(!ran.exists());
    }
}
