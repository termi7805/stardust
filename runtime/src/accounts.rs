use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, bail, ensure};
use stardust_core::{Backend, Engine, Problem};

use crate::{
    Tools,
    engines::{self, Launch},
    problem::Because,
    query::{self, Answer},
};

pub(crate) struct Mount {
    pub source: PathBuf,
    pub target: &'static str,
    pub own: &'static [&'static str],
    pub fixed: &'static [(&'static str, &'static str)],
}

struct Layout {
    folder: &'static str,
    mounted: &'static str,
    target: &'static str,
    sessions: &'static [&'static str],
    own: &'static [&'static str],
    fixed: &'static [(&'static str, &'static str)],
    key: Option<&'static str>,
}

const KEY: &str = "clave";
const LOCK_LIMIT: Duration = Duration::from_secs(5);
const STATUS_LIMIT: Duration = Duration::from_secs(12);
const STATUS_OUTPUT: usize = 1024 * 1024;
const STATUS_LASTS: Duration = Duration::from_secs(60);
const REJECTION_LASTS: Duration = Duration::from_secs(10 * 60);

const CLAUDE: Layout = Layout {
    folder: "claude",
    mounted: "",
    target: ".stardust",
    sessions: &[".claude/.credentials.json", ".anthropic"],
    own: &[
        ".claude/agents",
        ".claude/backups",
        ".claude/cache",
        ".claude/commands",
        ".claude/debug",
        ".claude/file-history",
        ".claude/hooks",
        ".claude/jobs",
        ".claude/output-styles",
        ".claude/plans",
        ".claude/plugins",
        ".claude/projects",
        ".claude/rules",
        ".claude/session-env",
        ".claude/sessions",
        ".claude/shell-snapshots",
        ".claude/skills",
        ".claude/tasks",
        ".claude/teams",
        ".claude/todos",
        ".claude/workflows",
    ],
    fixed: &[(".claude/settings.json", "{}\n"), (".claude/CLAUDE.md", "")],
    key: Some("ANTHROPIC_API_KEY"),
};

const CODEX: Layout = Layout {
    folder: "codex",
    mounted: "",
    target: ".codex",
    sessions: &["auth.json"],
    own: &[
        "archived_sessions",
        "cache",
        "hooks",
        "log",
        "memories",
        "plugins",
        "prompts",
        "rules",
        "sessions",
        "shell_snapshots",
        "skills",
        "tmp",
    ],
    fixed: &[
        ("config.toml", "cli_auth_credentials_store = \"file\"\n"),
        ("AGENTS.md", ""),
        ("AGENTS.override.md", ""),
        ("hooks.json", "{}\n"),
    ],
    key: None,
};

const ANTIGRAVITY: Layout = Layout {
    folder: "antigravity",
    mounted: ".gemini",
    target: ".gemini",
    sessions: &[
        ".gemini/antigravity-cli/antigravity-oauth-token-unified",
        ".gemini/antigravity-cli/antigravity-oauth-token",
    ],
    own: &[
        "config",
        "antigravity-cli/annotations",
        "antigravity-cli/brain",
        "antigravity-cli/cache",
        "antigravity-cli/conversations",
        "antigravity-cli/daemon",
        "antigravity-cli/implicit",
        "antigravity-cli/knowledge",
        "antigravity-cli/persistent_terminals",
        "antigravity-cli/plugin_cli_shims",
        "antigravity-cli/plugins",
        "antigravity-cli/skills",
    ],
    fixed: &[("antigravity-cli/settings.json", "{}\n"), ("GEMINI.md", "")],
    key: Some("GEMINI_API_KEY"),
};

fn layout(backend: Backend) -> Option<&'static Layout> {
    match backend {
        Backend::Claude => Some(&CLAUDE),
        Backend::Codex => Some(&CODEX),
        Backend::Antigravity => Some(&ANTIGRAVITY),
        Backend::Opencode => None,
    }
}

pub(crate) enum Account {
    Session(Mount),
    Key(&'static str, OsString),
}

pub(crate) fn open(tools: &Tools, backend: Backend) -> Result<Account> {
    let layout = layout(backend).because(Problem::NoAccount)?;
    let folder = tools.accounts.join(layout.folder);
    if let (Some(variable), Some(key)) = (layout.key, read_key(&folder)?) {
        return Ok(Account::Key(variable, key.into()));
    }
    let used = |path: &&str| {
        let path = folder.join(path);
        path.symlink_metadata().is_ok_and(|m| match m.is_dir() {
            true => fs::read_dir(&path).is_ok_and(|mut all| all.next().is_some()),
            false => m.len() > 0,
        })
    };
    ensure!(
        layout.sessions.iter().any(used),
        Problem::SignedOut { tool: backend, command: format!("stardust login {}", name(backend)) }
    );
    let source = folder.join(layout.mounted);
    prepare(&source, layout)?;
    let Layout { target, own, fixed, .. } = layout;
    Ok(Account::Session(Mount { source, target, own, fixed }))
}

pub fn name(backend: Backend) -> &'static str {
    match backend {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
        Backend::Opencode => "opencode",
        Backend::Antigravity => "agy",
    }
}

fn prepare(source: &Path, layout: &Layout) -> Result<()> {
    let folder = |path: &Path| -> Result<()> {
        match DirBuilder::new().mode(0o700).create(path) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => {
                Err(e).because(Problem::CannotCreate { path: path.into() })
            }
            _ => {
                ensure!(path.symlink_metadata()?.is_dir(), altered(path));
                Ok(())
            }
        }
    };
    let parents = |path: &str| -> Result<PathBuf> {
        let mut all = source.to_owned();
        for part in Path::new(path).parent().into_iter().flatten() {
            all.push(part);
            folder(&all)?;
        }
        Ok(source.join(path))
    };
    for own in layout.own {
        folder(&parents(own)?)?;
    }
    for (path, content) in layout.fixed {
        let path = parents(path)?;
        match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(mut file) => file.write_all(content.as_bytes())?,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                ensure!(path.symlink_metadata()?.is_file(), altered(&path));
            }
            Err(e) => return Err(e).because(Problem::CannotPrepareAccount),
        }
    }
    Ok(())
}

fn altered(path: &Path) -> Problem {
    Problem::AccountAltered { path: path.into() }
}

fn read_key(folder: &Path) -> Result<Option<String>> {
    match fs::read_to_string(folder.join(KEY)) {
        Ok(key) => Ok(Some(key)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).because(Problem::CannotReadKey),
    }
}

fn folder_of(tools: &Tools, backend: Backend) -> Result<(&'static Layout, PathBuf)> {
    let layout = layout(backend).because(Problem::OpencodeKeys)?;
    let path = &tools.program(backend).path;
    ensure!(path.exists(), Problem::NotInstalled { tool: backend });
    let folder = tools.accounts.join(layout.folder);
    DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let meta = folder.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0,
        Problem::MustBePrivate { path: folder.into() }
    );
    let mounted = folder.join(layout.mounted);
    DirBuilder::new().recursive(true).mode(0o700).create(&mounted)?;
    prepare(&mounted, layout)?;
    Ok((layout, folder))
}

pub fn adopt_orphans() {
    let _ = rustix::process::set_child_subreaper(Some(rustix::process::getpid()));
}

fn official(tools: &Tools, backend: Backend, folder: &Path) -> Command {
    let mut command = Command::new(&tools.program(backend).path);
    match backend {
        Backend::Claude => {
            for other in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"] {
                command.env_remove(other);
            }
            command.env("CLAUDE_CONFIG_DIR", folder.join(".claude"));
            command.env("ANTHROPIC_CONFIG_DIR", folder.join(".anthropic"));
        }
        Backend::Codex => {
            command.env("CODEX_HOME", folder);
        }
        Backend::Antigravity => {
            command.env("HOME", folder).env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true");
            command.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        }
        Backend::Opencode => {}
    }
    command
}

pub fn login(tools: &Tools, backend: Backend, extra: &[&str]) -> Result<Command> {
    let (_, folder) = folder_of(tools, backend)?;
    let mut command = official(tools, backend, &folder);
    match backend {
        Backend::Claude => command.args(["auth", "login"]),
        Backend::Codex => command.arg("login"),
        Backend::Antigravity | Backend::Opencode => command.args(["acp", "--login"]),
    };
    command.args(extra);
    Ok(command)
}

pub fn lock(tools: &Tools, backend: Backend) -> Result<fs::File> {
    folder_of(tools, backend)?;
    let path = tools.accounts.join(format!(".{}.lock", name(backend)));
    let file =
        OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    let started = Instant::now();
    while file.try_lock().is_err() {
        ensure!(started.elapsed() < LOCK_LIMIT, Problem::AccountBusy { tool: backend });
        thread::sleep(Duration::from_millis(50));
    }
    Ok(file)
}

pub fn confirm_login(tools: &Tools, backend: Backend) -> Result<bool> {
    let (_, folder) = folder_of(tools, backend)?;
    let mut command = official(tools, backend, &folder);
    command.args(status_args(backend));
    let signed_in = ask_status(command, STATUS_LIMIT)?;
    if signed_in == Some(false) {
        return Ok(false);
    }
    remove_key(&folder)?;
    Ok(true)
}

fn ask_status(mut command: Command, limit: Duration) -> Result<Option<bool>> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("stdout es una tubería");
    let mut stderr = child.stderr.take().expect("stderr es una tubería");
    rustix::io::ioctl_fionbio(&stdout, true)?;
    rustix::io::ioctl_fionbio(&stderr, true)?;
    let (mut output, mut errors) = (vec![], vec![]);
    let started = Instant::now();
    let status = loop {
        let ended = child.try_wait()?;
        let late = started.elapsed() > limit;
        let more = read_ready(&mut stdout, &mut output)? | read_ready(&mut stderr, &mut errors)?;
        match ended {
            Some(status) if late || !more => break status,
            None if late => {
                let _ = child.kill();
                break child.wait()?;
            }
            _ if !more => thread::sleep(Duration::from_millis(50)),
            _ => {}
        }
    };
    let text = [output, errors].concat();
    Ok(understand(status.code(), &String::from_utf8_lossy(&text)))
}

fn read_ready(from: &mut impl Read, kept: &mut Vec<u8>) -> Result<bool> {
    let mut chunk = [0; 64 * 1024];
    match from.read(&mut chunk) {
        Ok(read) => {
            let room = STATUS_OUTPUT - kept.len();
            kept.extend_from_slice(&chunk[..read.min(room)]);
            Ok(read > 0)
        }
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
        Err(e) if e.kind() == ErrorKind::Interrupted => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn status_args(backend: Backend) -> &'static [&'static str] {
    match backend {
        Backend::Claude => &["auth", "status", "--json"],
        Backend::Codex => &["login", "status"],
        Backend::Antigravity | Backend::Opencode => &["login", "--status"],
    }
}

fn understand(code: Option<i32>, text: &str) -> Option<bool> {
    let text: String = text.to_lowercase().split_whitespace().collect();
    let missing = ["\"loggedin\":false", "notloggedin", "notsignedin", "invalid_grant"];
    if missing.iter().any(|reason| text.contains(reason)) {
        Some(false)
    } else {
        (code == Some(0)).then_some(true)
    }
}

type Stamp = (u64, u64, Option<SystemTime>);

struct Known {
    stamp: Stamp,
    at: Instant,
    lasts: Duration,
    valid: bool,
}

static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Known>>> = LazyLock::new(Mutex::default);

fn know(folder: PathBuf, stamp: Stamp, valid: bool, lasts: Duration) {
    let known = Known { stamp, at: Instant::now(), lasts, valid };
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(folder, known);
}

fn stamp(folder: &Path, layout: &Layout) -> Stamp {
    let mut pending: Vec<_> = layout.sessions.iter().map(|path| folder.join(path)).collect();
    let mut stamp = (0, 0, None);
    while let Some(path) = pending.pop() {
        let Ok(meta) = path.symlink_metadata() else { continue };
        if meta.is_dir() {
            let entries = fs::read_dir(&path).into_iter().flatten().flatten();
            pending.extend(entries.map(|entry| entry.path()));
        } else {
            stamp = (stamp.0 + 1, stamp.1 + meta.len(), stamp.2.max(meta.modified().ok()));
        }
    }
    stamp
}

pub(crate) fn reject(tools: &Tools, backend: Backend) {
    if let Some(layout) = layout(backend) {
        let folder = tools.accounts.join(layout.folder);
        let stamp = stamp(&folder, layout);
        know(folder, stamp, false, REJECTION_LASTS);
    }
}

pub(crate) async fn expired(tools: &Tools, backend: Backend) -> Option<Problem> {
    let layout = layout(backend)?;
    let folder = tools.accounts.join(layout.folder);
    if read_key(&folder).ok()?.is_some() {
        return None;
    }
    let expired = Problem::SessionExpired { tool: backend };
    let now = stamp(&folder, layout);
    let known = {
        let all = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = all.get(&folder).filter(|k| k.stamp == now && k.at.elapsed() < k.lasts);
        known.map(|known| known.valid)
    };
    if let Some(valid) = known {
        return (!valid).then_some(expired);
    }
    let engine = Engine::new(backend, None);
    let args = status_args(backend).iter().map(|&arg| arg.into()).collect();
    let launch = engines::launch(tools, &engine, "", "").ok()?;
    let launch = Launch { args, input: String::new(), acp: None, ..launch };
    let asked = query::run(tools, backend, launch, STATUS_LIMIT, |_| query::Next::Wait).await;
    let Answer { output, errors, code } = asked.ok()?;
    let valid = understand(code, &format!("{output}\n{errors}"))?;
    know(folder.clone(), stamp(&folder, layout), valid, STATUS_LASTS);
    (!valid).then_some(expired)
}

pub fn logout(tools: &Tools, backend: Backend) -> Result<Command> {
    let (_, folder) = folder_of(tools, backend)?;
    remove_key(&folder)?;
    let mut command = official(tools, backend, &folder);
    match backend {
        Backend::Claude => command.args(["auth", "logout"]),
        Backend::Codex | Backend::Antigravity | Backend::Opencode => command.arg("logout"),
    };
    Ok(command)
}

pub fn save_key(tools: &Tools, backend: Backend, key: &str) -> Result<()> {
    let (layout, folder) = folder_of(tools, backend)?;
    if layout.key.is_none() {
        bail!(Problem::OwnKey { tool: backend });
    }
    let key = key.trim();
    let valid = (8..=500).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic());
    ensure!(valid, Problem::BadKey);
    let mut file = tempfile::Builder::new().prefix(".clave-").tempfile_in(&folder)?;
    file.write_all(key.as_bytes())?;
    file.persist(folder.join(KEY)).because(Problem::CannotSaveKey)?;
    Ok(())
}

fn remove_key(folder: &Path) -> Result<()> {
    match fs::remove_file(folder.join(KEY)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).because(Problem::CannotRemoveKey),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::problem::said;

    fn tools(dir: &Path) -> Tools {
        let mut tools = Tools::detect().unwrap();
        tools.accounts = dir.join("cuentas");
        for program in [&mut tools.claude, &mut tools.codex, &mut tools.antigravity] {
            program.path = "/bin/true".into();
        }
        tools
    }

    #[test]
    fn the_official_program_keeps_its_own_session() {
        let dir = tempfile::tempdir().unwrap();
        let tools = tools(dir.path());
        for (backend, variable, session) in [
            (Backend::Claude, "CLAUDE_CONFIG_DIR", ".credentials.json"),
            (Backend::Codex, "CODEX_HOME", "auth.json"),
            (Backend::Antigravity, "HOME", ".gemini/antigravity-cli/antigravity-oauth-token"),
        ] {
            let error = said(open(&tools, backend).err().unwrap());
            assert!(error.ends_with(&format!(": `stardust login {}`", name(backend))), "{error}");
            let login = login(&tools, backend, &[]).unwrap();
            let home = login.get_envs().find(|(k, _)| *k == variable).unwrap().1.unwrap();
            assert!(Path::new(home).starts_with(dir.path()));
            let mut file = OpenOptions::new();
            let path = Path::new(home).join(session);
            file.write(true).create(true).mode(0o200).open(path).unwrap().write_all(b"x").unwrap();
            let Ok(Account::Session(mount)) = open(&tools, backend) else { panic!("{backend:?}") };
            assert!(mount.source.starts_with(dir.path()));
        }
    }

    #[test]
    fn a_key_replaces_the_session_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let tools = tools(dir.path());
        assert!(save_key(&tools, Backend::Claude, "con espacios no").is_err());
        assert!(save_key(&tools, Backend::Codex, "sk-12345678").is_err());
        save_key(&tools, Backend::Claude, " sk-12345678\n").unwrap();
        let Ok(Account::Key(variable, key)) = open(&tools, Backend::Claude) else { panic!() };
        assert_eq!((variable, key), ("ANTHROPIC_API_KEY", "sk-12345678".into()));
        let mode = tools.accounts.join("claude").join(KEY).metadata().unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        logout(&tools, Backend::Claude).unwrap();
        assert!(open(&tools, Backend::Claude).is_err());
    }

    fn script(tools: &mut Tools, dir: &Path, body: &str) {
        tools.claude.path = dir.join("claude-falso");
        fs::write(&tools.claude.path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&tools.claude.path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn the_key_survives_until_the_login_is_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = tools(dir.path());
        save_key(&tools, Backend::Claude, "sk-12345678").unwrap();
        let kept = |tools: &Tools| matches!(open(tools, Backend::Claude), Ok(Account::Key(..)));
        login(&tools, Backend::Claude, &[]).unwrap();
        assert!(kept(&tools));
        script(&mut tools, dir.path(), "echo '{ \"loggedIn\": false }'; exit 1");
        assert!(!confirm_login(&tools, Backend::Claude).unwrap() && kept(&tools));
        script(&mut tools, dir.path(), "[ \"$*\" = 'auth status --json' ] || echo not logged in");
        assert!(confirm_login(&tools, Backend::Claude).unwrap() && !kept(&tools));
    }

    #[test]
    fn a_status_that_says_too_much_does_not_get_stuck() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = tools(dir.path());
        let noise = "head -c 400000 /dev/zero; head -c 400000 /dev/zero >&2";
        for (end, signed_in) in [("echo not logged in >&2; exit 1", false), ("exit 0", true)] {
            script(&mut tools, dir.path(), &format!("{noise}; {end}"));
            let started = Instant::now();
            assert_eq!(confirm_login(&tools, Backend::Claude).unwrap(), signed_in);
            assert!(started.elapsed() < STATUS_LIMIT / 2, "{:?}", started.elapsed());
        }
    }

    #[test]
    fn a_status_keeps_its_limit_with_the_pipes_left_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = tools(dir.path());
        for (body, signed_in) in [
            ("sleep 8 & echo not logged in; exit 1", Some(false)),
            ("sleep 8 & exit 0", Some(true)),
            ("sleep 8 & exec sleep 8", None),
            ("exec cat /dev/zero", None),
        ] {
            script(&mut tools, dir.path(), body);
            let command = Command::new(&tools.claude.path);
            let started = Instant::now();
            assert_eq!(ask_status(command, Duration::from_secs(1)).unwrap(), signed_in, "{body}");
            assert!(started.elapsed() < Duration::from_secs(4), "{body}");
        }
    }

    #[test]
    fn agy_signs_in_by_acp_and_keeps_its_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = tools(dir.path());
        let command = login(&tools, Backend::Antigravity, &[]).unwrap();
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["acp", "--login"]);
        assert!(command.get_envs().any(|(k, v)| k == "DISPLAY" && v.is_none()));
        script(&mut tools, dir.path(), "[ \"$*\" = 'login --status' ] || echo not signed in");
        tools.antigravity.path = tools.claude.path.clone();
        assert!(confirm_login(&tools, Backend::Antigravity).unwrap());
    }

    #[test]
    fn a_status_that_cannot_be_read_says_nothing() {
        assert_eq!(understand(Some(0), "Logged in using ChatGPT"), Some(true));
        assert_eq!(understand(Some(1), "Not logged in"), Some(false));
        assert_eq!(understand(Some(1), "Error: not signed in; run 'agy login'"), Some(false));
        let offline = "Error: could not verify saved credentials: connection refused";
        assert_eq!(understand(Some(1), offline), None);
        assert_eq!(understand(None, ""), None);
    }

    #[test]
    fn agy_sessions_are_found_under_both_names() {
        for name in ["antigravity-oauth-token", "antigravity-oauth-token-unified"] {
            let dir = tempfile::tempdir().unwrap();
            let tools = tools(dir.path());
            login(&tools, Backend::Antigravity, &[]).unwrap();
            assert!(open(&tools, Backend::Antigravity).is_err());
            let folder = tools.accounts.join("antigravity/.gemini/antigravity-cli");
            fs::write(folder.join(name), "x").unwrap();
            assert!(
                matches!(open(&tools, Backend::Antigravity), Ok(Account::Session(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn only_one_login_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let tools = tools(dir.path());
        let first = lock(&tools, Backend::Claude).unwrap();
        lock(&tools, Backend::Codex).unwrap();
        assert!(said(lock(&tools, Backend::Claude).unwrap_err()).contains("otra ventana"));
        drop(first);
        lock(&tools, Backend::Claude).unwrap();
    }

    #[test]
    fn links_left_by_an_agent_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let tools = tools(dir.path());
        let outside = dir.path().join("fuera");
        fs::create_dir(&outside).unwrap();
        login(&tools, Backend::Codex, &[]).unwrap();
        let folder = tools.accounts.join("codex");
        fs::write(folder.join("auth.json"), "x").unwrap();
        fs::remove_dir(folder.join("rules")).unwrap();
        symlink(&outside, folder.join("rules")).unwrap();
        assert!(said(open(&tools, Backend::Codex).err().unwrap()).contains("agente"));
        fs::remove_file(folder.join("rules")).unwrap();
        fs::remove_file(folder.join("config.toml")).unwrap();
        symlink(outside.join("nuevo"), folder.join("config.toml")).unwrap();
        assert!(open(&tools, Backend::Codex).is_err() && !outside.join("nuevo").exists());
    }
}
