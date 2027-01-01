use std::{
    collections::{BTreeSet, HashSet},
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::{Action, Problem};
use tokio::{io::AsyncWriteExt, time::timeout};

use super::{
    CONFIG, MAX_FILE, MAX_OUTPUT, MAX_TOTAL, Output, QUOTA, Repo, TIMEOUT, command, is_junction,
    output, read_capped, run, special_files,
};
use crate::{
    problem::Because,
    sandbox::{Stream, Tools, direct::DirectRunning, direct::DirectSandbox},
};

const MAX_EXCLUDED: usize = 16 * 1024;
const CARRIED: &str = "^core\\.(autocrlf|eol|symlinks|ignorecase|filemode|precomposeunicode)$";
const HEAVY: [&str; 4] = ["node_modules", ".venv", "venv", "vendor"];
const AGENT_FILES: [&str; 17] = [
    "claude.md",
    "claude.local.md",
    "agents.md",
    "agents.override.md",
    "agent.md",
    "gemini.md",
    "context.md",
    ".claude",
    ".codex",
    ".opencode",
    ".gemini",
    ".agents",
    ".agent",
    ".antigravity",
    ".mcp.json",
    ".cursor",
    ".cursorrules",
];

pub(super) async fn guard(common: &Path, git_dir: &Path) -> Result<Vec<(String, String)>> {
    let mut dirs = BTreeSet::from([common.to_owned(), git_dir.to_owned()]);
    if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
        let own = |dir: &PathBuf| dir.join("config.worktree").exists();
        dirs.extend(entries.filter_map(|entry| Some(entry.ok()?.path())).filter(own));
    }
    let mut guarded: Vec<(String, String)> = [
        ("protocol.allow", "never"),
        ("credential.helper", ""),
        ("core.sshCommand", ""),
        ("merge.default", ""),
    ]
    .map(|(key, value)| (key.into(), value.into()))
    .into();
    let mut names = BTreeSet::new();
    for dir in dirs {
        let mut cmd = command();
        cmd.arg("--git-dir").arg(&dir).current_dir(common);
        cmd.args(["config", "--null", "--name-only", "--list"]);
        let listed = output(&mut cmd).await?.ok(Action::ReadSettings)?;
        names.extend(listed.split('\0').map(str::to_owned));
    }
    for name in &names {
        let Some((section, rest)) = name.split_once('.') else { continue };
        let Some((who, key)) = rest.rsplit_once('.') else { continue };
        match (section, key) {
            ("filter", "clean" | "smudge" | "process") => {
                guarded.push((name.clone(), String::new()));
                guarded.push((format!("filter.{who}.required"), "false".into()));
            }
            ("merge", "driver") => guarded.push((name.clone(), "exit 1".into())),
            ("hook", _) => guarded.push((format!("hook.{who}.enabled"), "false".into())),
            _ => {}
        }
    }
    Ok(guarded)
}

pub(super) fn seal<'a>(
    config: impl Iterator<Item = (&'a str, &'a str)>,
) -> Vec<(String, OsString)> {
    let mut env: Vec<(String, OsString)> =
        [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")]
            .map(|(key, value)| (key.into(), value.into()))
            .into();
    let mut count = 0;
    for (key, value) in config {
        env.push((format!("GIT_CONFIG_KEY_{count}"), key.into()));
        env.push((format!("GIT_CONFIG_VALUE_{count}"), value.into()));
        count += 1;
    }
    env.push(("GIT_CONFIG_COUNT".into(), count.to_string().into()));
    env
}

pub(super) struct Shadow {
    tools: Tools,
    holder: DirectSandbox,
    work_tree: PathBuf,
    env: Vec<(String, OsString)>,
}

struct Ran {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

impl Ran {
    fn ok(self, action: Action) -> Result<Vec<u8>> {
        Output { code: self.code, stdout: String::new(), stderr: self.stderr }.ok(action)?;
        Ok(self.stdout)
    }
}

pub(super) enum Rules {
    Everyones,
    OnlyOfTheCommit,
}

impl Shadow {
    pub(super) async fn new(repo: &Repo, base: &str, rules: Rules) -> Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let tools = Tools::detect()?;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("git-{}-{count}", std::process::id());
        let holder = DirectSandbox::private(&tools, &name, QUOTA)?;
        let dir = holder.files().join("git");
        let write = |name: &str, content: &[u8]| {
            fs::write(dir.join(name), content).because(Problem::SandboxFiles)
        };
        for folder in ["objects/info", "objects/pack", "refs/heads", "info"] {
            fs::create_dir_all(dir.join(folder)).because(Problem::SandboxFiles)?;
        }
        let objects = repo.common.join("objects");
        write(
            "objects/info/alternates",
            &[objects.as_os_str().as_encoded_bytes(), b"\n"].concat(),
        )?;
        write("HEAD", format!("{base}\n").as_bytes())?;
        write("empty", b"")?;
        let format = if repo.empty_tree.len() == 64 {
            "[core]\n\trepositoryformatversion = 1\n\tbare = false\n[extensions]\n\tobjectformat = sha256\n"
        } else {
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"
        };
        write("config", format.as_bytes())?;

        let mut config: Vec<(String, String)> = vec![];
        let carried = repo.try_git(&["config", "--null", "--get-regexp", CARRIED]).await?.stdout;
        for entry in carried.split('\0') {
            let Some((key, value)) = entry.split_once('\n') else { continue };
            let known = ["true", "false", "yes", "no", "on", "off", "1", "0"];
            let ends = ["input", "lf", "crlf", "native"];
            if known.iter().chain(&ends).any(|known| value.eq_ignore_ascii_case(known)) {
                config.push((key.into(), value.into()));
            }
        }
        let fixed = CONFIG.iter().filter_map(|entry| entry.split_once('='));
        config.extend(fixed.map(|(key, value)| (key.into(), value.into())));
        for (key, value) in [
            ("core.sparseCheckout", "false"),
            ("core.untrackedCache", "false"),
            ("core.safecrlf", "false"),
            ("core.protectNTFS", "true"),
            ("core.longpaths", "true"),
            ("protocol.allow", "never"),
            ("credential.helper", ""),
        ] {
            config.push((key.into(), value.into()));
        }
        let mut excludes = dir.join("empty");
        if matches!(rules, Rules::Everyones) {
            if let Ok(own) = fs::read(repo.common.join("info/exclude")) {
                write("info/exclude", &own)?;
            }
            if let Some(global) = repo.user_excludes().await {
                write("excludes", &global)?;
                excludes = dir.join("excludes");
            }
        }
        let excludes = excludes.to_str().because(Problem::SandboxFiles)?.replace('\\', "/");
        config.push(("core.excludesFile".into(), excludes));

        let mut env = seal(config.iter().map(|(key, value)| (key.as_str(), value.as_str())));
        let empty = dir.join("empty");
        for (key, value) in [
            ("GIT_DIR", dir.as_os_str()),
            ("GIT_INDEX_FILE", dir.join("index").as_os_str()),
            ("GIT_ATTR_SOURCE", OsStr::new(&repo.empty_tree)),
            ("GIT_ATTR_NOSYSTEM", OsStr::new("1")),
            ("GIT_CONFIG_NOSYSTEM", OsStr::new("1")),
            ("GIT_CONFIG_SYSTEM", empty.as_os_str()),
            ("GIT_CONFIG_GLOBAL", empty.as_os_str()),
            ("GIT_TERMINAL_PROMPT", OsStr::new("0")),
            ("GIT_OPTIONAL_LOCKS", OsStr::new("0")),
            ("LC_ALL", OsStr::new("C")),
        ] {
            env.push((key.into(), value.into()));
        }
        Ok(Self { tools, holder, work_tree: PathBuf::new(), env })
    }

    pub(super) fn dir(&self) -> PathBuf {
        self.holder.files().join("git")
    }

    fn over(&mut self, work_tree: &Path) {
        self.work_tree = work_tree.to_owned();
        self.env.push(("GIT_WORK_TREE".into(), work_tree.into()));
    }

    fn take_index(&self, git_dir: &Path) -> Result<()> {
        for entry in fs::read_dir(git_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let wanted = name == "index"
                || name.to_str().is_some_and(|name| name.starts_with("sharedindex."));
            if wanted && entry.file_type()?.is_file() {
                let own = self.dir().join(name);
                fs::copy(entry.path(), &own).because(Problem::SandboxFiles)?;
                let written = entry.metadata()?.modified()?;
                fs::File::options().write(true).open(&own)?.set_modified(written)?;
            }
        }
        Ok(())
    }

    async fn start(&self, args: &[OsString], stdin: Stream) -> Result<DirectRunning> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("git-step-{}-{count}", std::process::id());
        let mut direct = DirectSandbox::private(&self.tools, &name, QUOTA)?;
        for (key, value) in &self.env {
            direct.env(key, value);
        }
        let mut program: Vec<OsString> = vec![self.tools.git.clone().into(), "--no-pager".into()];
        program.extend(["-C".into(), self.work_tree.clone().into()]);
        program.extend(args.iter().cloned());
        direct.spawn(&program, stdin, Stream::Piped, Stream::Piped).await
    }

    async fn run(&self, args: &[OsString], input: &[u8]) -> Result<Ran> {
        let mut running = self.start(args, Stream::Piped).await?;
        let mut stdin = running.child.stdin.take().context("git sin entrada")?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let stderr = running.child.stderr.take().context("git sin salida")?;
        let send = async {
            let _ = stdin.write_all(input).await;
            let _ = stdin.flush().await;
            drop(stdin);
        };
        let ((), stdout, stderr) =
            tokio::join!(send, read_capped(stdout, MAX_OUTPUT), read_capped(stderr, 1 << 20));
        let (stdout, stderr) = (stdout?, String::from_utf8_lossy(&stderr?).into_owned());
        let code = running.wait().await?;
        running.finish().await?;
        Ok(Ran { code, stdout, stderr })
    }

    pub(super) async fn git(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let owned: Vec<OsString> = args.iter().map(Into::into).collect();
        self.run(&owned, input).await?.ok(run(args[0]))
    }

    async fn ignored(&self, names: &[String], no_index: bool) -> Result<HashSet<String>> {
        if names.is_empty() {
            return Ok(HashSet::new());
        }
        let mut args: Vec<OsString> = ["check-ignore", "-z", "--stdin"].map(Into::into).into();
        args.extend(no_index.then(|| "--no-index".into()));
        let ran = self.run(&args, joined(names).as_bytes()).await?;
        match ran.code {
            Some(0 | 1) => Ok(listed(&ran.stdout)?.into_iter().collect()),
            _ => ran.ok(Action::SaveChanges).map(|_| HashSet::new()),
        }
    }

    async fn index(&self) -> Result<Vec<(bool, String)>> {
        let entries = listed(&self.git(&["ls-files", "-z", "--stage"], b"").await?)?;
        let mut found = vec![];
        for entry in entries {
            let (data, name) = entry.split_once('\t').because(Problem::BadTree)?;
            ensure!(stays_inside(name), Problem::BadTree);
            found.push((data.starts_with("160000 "), name.to_owned()));
        }
        Ok(found)
    }

    async fn off_limits(&self) -> Result<(Vec<String>, Vec<String>)> {
        let index = self.index().await?;
        let (links, files): (Vec<_>, Vec<_>) = index.into_iter().partition(|(link, _)| *link);
        let there = |name: &String| {
            let path = self.work_tree.join(name);
            fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) || is_junction(&path)
        };
        let links: Vec<String> = links.into_iter().map(|(_, name)| name).filter(there).collect();
        let tracked = folders_of(files.iter().map(|(_, name)| name.as_str()));
        let mut found = specials(&self.work_tree).await?;
        found.retain(|name| !links.iter().any(|link| beneath(name, link)));
        let ignored = self.ignored(&found, false).await?;
        found.retain(|name| !ignored.contains(name) || tracked.contains(&folded(name)));
        Ok((links, found))
    }
}

fn joined(names: &[String]) -> String {
    names.iter().flat_map(|name| [name.as_str(), "\0"]).collect()
}

fn listed(bytes: &[u8]) -> Result<Vec<String>> {
    bytes
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8(name.into()).because(Problem::BadTree))
        .collect()
}

fn folded(name: &str) -> String {
    if cfg!(windows) { name.to_lowercase() } else { name.to_owned() }
}

fn beneath(name: &str, folder: &str) -> bool {
    let (name, folder) = (folded(name), folded(folder));
    name.strip_prefix(&folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn folders_of<'a>(names: impl Iterator<Item = &'a str>) -> HashSet<String> {
    let mut folders = HashSet::new();
    for name in names {
        let name = folded(name);
        let ends = name.match_indices('/').map(|(at, _)| at).chain([name.len()]);
        folders.extend(ends.map(|at| name[..at].to_owned()));
    }
    folders
}

fn stays_inside(name: &str) -> bool {
    let strange = |part: &str| {
        part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git")
    };
    !name.split('/').any(strange) && !(cfg!(windows) && name.contains(['\\', ':']))
}

fn slashed(path: &Path) -> Option<String> {
    let name = path.to_str()?;
    Some(if cfg!(windows) { name.replace('\\', "/") } else { name.to_owned() })
}

async fn specials(root: &Path) -> Result<Vec<String>> {
    let root = root.to_owned();
    let found = tokio::task::spawn_blocking(move || special_files(&root)).await??;
    let mut names = vec![];
    for path in found {
        let repository = path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(".git"));
        let special = match path.parent() {
            Some(parent) if repository => parent,
            _ => &path,
        };
        let name = slashed(special).because(Problem::SpecialFile { path: (&path).into() })?;
        if !name.is_empty() {
            names.push(name);
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

fn except(names: &[String]) -> Result<Vec<OsString>> {
    let magic =
        if cfg!(windows) { ":(exclude,top,literal,icase)" } else { ":(exclude,top,literal)" };
    let mut args: Vec<OsString> = vec!["--".into(), ".".into()];
    let mut size = 0;
    for name in names {
        size += magic.len() + name.len() + 3;
        ensure!(size < MAX_EXCLUDED, Problem::TooManyNested);
        args.push(format!("{magic}{name}").into());
    }
    Ok(args)
}

fn check_sizes(root: &Path, names: &[String]) -> Result<()> {
    let big = Problem::BigFiles { file_mb: MAX_FILE >> 20, total_mb: MAX_TOTAL >> 20 };
    let mut total = 0;
    for name in names {
        let Ok(meta) = fs::symlink_metadata(root.join(name)) else { continue };
        if meta.is_file() {
            total += meta.len();
            ensure!(meta.len() <= MAX_FILE && total <= MAX_TOTAL, big.clone());
        }
    }
    Ok(())
}

pub(super) async fn import_tree(
    repo: &Repo,
    path: &Path,
    git_dir: &Path,
    base: &str,
) -> Result<String> {
    let work = async {
        let mut shadow = Shadow::new(repo, base, Rules::Everyones).await?;
        shadow.over(path);
        shadow.take_index(git_dir)?;
        let (links, found) = shadow.off_limits().await?;
        let with = |args: &[&str], names: &[OsString]| {
            args.iter().map(Into::into).chain(names.iter().cloned()).collect::<Vec<OsString>>()
        };
        if path != repo.root {
            for link in &links {
                let literal = format!(":(top,literal){link}");
                let args = ["ls-files", "-z", "--modified", "--", &literal];
                ensure!(shadow.git(&args, b"").await?.is_empty(), Problem::Submodule);
            }
            if let Some(name) = found.first() {
                let place = path.join(name);
                ensure!(!is_junction(&place), Problem::SpecialFile { path: (&place).into() });
                bail!(Problem::NestedRepository { path: name.into() });
            }
        }
        let names = except(&[links, found].concat())?;
        let changed =
            with(&["ls-files", "-z", "--others", "--modified", "--exclude-standard"], &names);
        let changed = listed(&shadow.run(&changed, b"").await?.ok(Action::SaveChanges)?)?;
        check_sizes(path, &changed)?;
        shadow.run(&with(&["add", "--all"], &names), b"").await?.ok(Action::SaveChanges)?;
        let tree = shadow.git(&["write-tree"], b"").await?;
        let tree = String::from_utf8_lossy(&tree).trim().to_owned();
        ensure!(
            tree.len() == base.len() && tree.bytes().all(|b| b.is_ascii_hexdigit()),
            Problem::BadTree
        );
        let new = ["rev-list", "--objects", "--no-object-names", &tree, "--not", base];
        let new = shadow.git(&new, b"").await?;
        if new.is_empty() {
            return Ok(tree);
        }
        let pack = ["pack-objects", "--quiet", "--stdout", "--window=0"].map(Into::into);
        let mut running = shadow.start(&pack, Stream::Piped).await?;
        let mut stdin = running.child.stdin.take().context("git sin entrada")?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let stderr = running.child.stderr.take().context("git sin salida")?;
        let send = async {
            let _ = stdin.write_all(&new).await;
            let _ = stdin.flush().await;
            drop(stdin);
        };
        let ((), imported, stderr) =
            tokio::join!(send, repo.index_pack(stdout), read_capped(stderr, 1 << 20));
        let (imported, stderr) = (imported?, String::from_utf8_lossy(&stderr?).into_owned());
        let code = running.wait().await?;
        running.finish().await?;
        Output { code, stdout: String::new(), stderr }.ok(Action::SaveChanges)?;
        imported.ok(Action::SaveChanges)?;
        Ok(tree)
    };
    timeout(Duration::from_secs(QUOTA.timeout_secs), work).await.because(Problem::GitSlow)?
}

pub(super) async fn ignored(repo: &Repo, base: &str, found: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let work = async {
        let mut shadow = Shadow::new(repo, base, Rules::Everyones).await?;
        let rules = shadow.holder.files().join("rules");
        fs::create_dir_all(&rules).because(Problem::SandboxFiles)?;
        shadow.over(&rules);
        shadow.git(&["read-tree", base], b"").await?;
        let files = shadow.git(&["ls-files", "-z", "--", ":(glob)**/.gitignore"], b"").await?;
        if !files.is_empty() {
            shadow.git(&["checkout-index", "-z", "--stdin"], &files).await?;
        }
        let (found, names): (Vec<_>, Vec<_>) =
            found.iter().filter_map(|path| Some((path, slashed(path)?))).unzip();
        let ignored = shadow.ignored(&names, true).await?;
        let pairs = found.into_iter().zip(&names);
        Ok(pairs
            .filter(|(_, name)| ignored.contains(*name))
            .map(|(path, _)| path.clone())
            .collect())
    };
    timeout(Duration::from_secs(QUOTA.timeout_secs), work).await.because(Problem::GitSlow)?
}

pub(super) async fn clean(repo: &Repo, path: &Path, git_dir: &Path, base: &str) -> Result<()> {
    let work = async {
        let mut shadow = Shadow::new(repo, base, Rules::OnlyOfTheCommit).await?;
        shadow.over(path);
        shadow.take_index(git_dir)?;
        let index = shadow.index().await?;
        let target =
            listed(&shadow.git(&["ls-tree", "-r", "-z", "--name-only", base], b"").await?)?;
        let names = index.iter().map(|(_, name)| name).chain(&target);
        let tracked = folders_of(names.map(String::as_str));
        let root = path.to_owned();
        tokio::task::spawn_blocking(move || strip(&root, &root, false, &tracked)).await??;
        shadow.git(&["read-tree", "--reset", "-u", base], b"").await?;
        let mut left = specials(path).await?;
        left.retain(|name| is_junction(&path.join(name)));
        let ignored = shadow.ignored(&left, false).await?;
        for name in left.iter().filter(|name| !ignored.contains(*name)) {
            fs::remove_dir(path.join(name)).because(Problem::CannotClean)?;
        }
        shadow.git(&["clean", "-ffdq"], b"").await?;
        anyhow::Ok(())
    };
    timeout(TIMEOUT, work).await.because(Problem::GitSlow)?
}

fn strip(root: &Path, dir: &Path, heavy: bool, tracked: &HashSet<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if dir == root && name == ".git" {
            continue;
        }
        if is_junction(&path) {
            let inside = path.strip_prefix(root).ok().and_then(slashed);
            if !heavy || inside.is_none_or(|name| tracked.contains(&folded(&name))) {
                fs::remove_dir(&path)?;
            }
            continue;
        }
        let agents = AGENT_FILES.contains(&name.as_str()) || name.starts_with("opencode.json");
        if kind.is_dir() {
            let deep = heavy || HEAVY.contains(&name.as_str());
            match agents && !deep {
                true => fs::remove_dir_all(&path)?,
                false => strip(root, &path, deep, tracked)?,
            }
        } else if name == ".gitignore" || (agents && !heavy) {
            remove_file(&path)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn remove_file(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    match fs::symlink_metadata(path)?.file_type().is_symlink_dir() {
        true => fs::remove_dir(path),
        false => fs::remove_file(path),
    }
}

#[cfg(not(windows))]
fn remove_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}
