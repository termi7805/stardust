use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, bail, ensure};
use stardust_core::{Backend, Problem};
use stardust_system::{
    files,
    process::{unblock, with_console},
};

use crate::{
    Tools,
    engines::{self, Launch},
    keychain,
    problem::Because,
    query::{self, Answer},
};

pub(crate) struct Mount {
    pub source: PathBuf,
    pub target: &'static str,
    pub sessions: &'static [&'static str],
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
    login: &'static [&'static str],
    status: &'static [&'static str],
    logout: &'static [&'static str],
    key: Key,
}

#[derive(Clone, Copy)]
enum Key {
    Variable(&'static str),
    Flag(&'static str),
}

const KEY: &str = "clave";
const KEYCHAIN: &str = ".keychain";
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
    login: &["auth", "login"],
    status: &["auth", "status", "--json"],
    logout: &["auth", "logout"],
    key: Key::Variable("ANTHROPIC_API_KEY"),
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
    login: &["login"],
    status: &["login", "status"],
    logout: &["logout"],
    key: Key::Flag("--with-api-key"),
};

const ANTIGRAVITY: Layout = Layout {
    folder: "antigravity",
    mounted: ".gemini",
    target: ".gemini",
    sessions: &[
        "antigravity-cli/antigravity-oauth-token-unified",
        "antigravity-cli/antigravity-oauth-token",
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
    login: &["acp", "--login"],
    status: &["login", "--status"],
    logout: &["logout"],
    key: Key::Variable("GEMINI_API_KEY"),
};

const fn layout(backend: Backend) -> Option<&'static Layout> {
    match backend {
        Backend::Claude => Some(&CLAUDE),
        Backend::Codex => Some(&CODEX),
        Backend::Antigravity => Some(&ANTIGRAVITY),
        Backend::Opencode => None,
    }
}

const _: () = {
    let mut i = 0;
    while i < Backend::ALL.len() {
        let backend = Backend::ALL[i];
        assert!(layout(backend).is_some() == backend.traits().signs_in);
        i += 1;
    }
};

pub(crate) const CLAUDE_FOLDERS: [&str; 2] = ["CLAUDE_CONFIG_DIR", "ANTHROPIC_CONFIG_DIR"];
pub(crate) const KEEP_HISTORY: &str = r#"--settings={"cleanupPeriodDays":36500}"#;
pub(crate) const NO_SETTINGS: &str = "--setting-sources=";
const PROJECT_SETTINGS: &str = "--setting-sources=project,local";

pub(crate) fn read_project(tools: &Tools, launch: &mut Launch, folders: [&Path; 2]) {
    let home = files::real(&tools.home).ok();
    let of_person = |folder: &Path| files::real(folder).ok() == home;
    if launch.shared_session && !folders.into_iter().any(of_person) {
        let sources = launch.args.iter_mut().filter(|arg| *arg == NO_SETTINGS);
        sources.for_each(|arg| *arg = PROJECT_SETTINGS.into());
    }
}

fn is_foreign(name: &str) -> bool {
    let starts = ["ANTHROPIC_", "CLAUDE_CODE_OAUTH_", "CLAUDE_CODE_USE_"];
    CLAUDE_FOLDERS.contains(&name) || starts.iter().any(|start| name.starts_with(start))
}

pub(crate) fn foreign_variables() -> impl Iterator<Item = OsString> {
    let all = std::env::vars_os().map(|(name, _)| name);
    all.filter(|name| name.to_str().is_some_and(is_foreign))
}

pub(crate) enum Account {
    Session(Mount),
    Shared,
    Key(&'static str, OsString),
}

pub(crate) fn open(tools: &Tools, backend: Backend) -> Result<Account> {
    let layout = layout(backend).because(Problem::NoAccount)?;
    let folder = tools.accounts.join(layout.folder);
    if let (Key::Variable(variable), Some(key)) = (layout.key, read_key(&folder)?) {
        return Ok(Account::Key(variable, key.into()));
    }
    let source = folder.join(layout.mounted);
    if !has_session(&source, layout) {
        ensure!(shared(tools, backend), signed_out(backend));
        return Ok(Account::Shared);
    }
    prepare(&source, layout)?;
    let Layout { target, sessions, own, fixed, .. } = layout;
    Ok(Account::Session(Mount { source, target, sessions, own, fixed }))
}

fn has_session(source: &Path, layout: &Layout) -> bool {
    layout.sessions.iter().any(|path| {
        let path = source.join(path);
        path.symlink_metadata().is_ok_and(|m| match m.is_dir() {
            true => fs::read_dir(&path).is_ok_and(|mut all| all.next().is_some()),
            false => m.len() > 0,
        })
    })
}

fn signed_out(backend: Backend) -> Problem {
    let command = format!("stardust login {}", backend.program());
    Problem::SignedOut { tool: backend, command }
}

pub(crate) fn shared(tools: &Tools, backend: Backend) -> bool {
    let Some(layout) = layout(backend).filter(|_| tools.shares_sessions) else { return false };
    let folder = tools.accounts.join(layout.folder);
    backend == Backend::Claude
        && !folder.join(KEY).exists()
        && !has_session(&folder.join(layout.mounted), layout)
}

fn prepare(source: &Path, layout: &Layout) -> Result<()> {
    let folder = |path: &Path| -> Result<()> {
        match files::new_private_folder(path) {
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
        match files::private_file(OpenOptions::new().write(true).create_new(true)).open(&path) {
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
    files::private_folder(&folder)?;
    ensure!(
        files::is_private(&folder.symlink_metadata()?),
        Problem::MustBePrivate { path: folder.into() }
    );
    let mounted = folder.join(layout.mounted);
    files::private_folder(&mounted)?;
    prepare(&mounted, layout)?;
    Ok((layout, folder))
}

fn official(tools: &Tools, backend: Backend, folder: &Path) -> Result<Command> {
    let program = &tools.program(backend).path;
    let mut command = with_console(program);
    if cfg!(target_os = "macos") {
        let stand_in = match backend {
            Backend::Claude => Some(keychain::stand_in(&tools.accounts.join(KEYCHAIN))?),
            _ => None,
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        command.env("PATH", tools.path_for(program, stand_in, &path)?);
    }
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
    Ok(command)
}

pub fn login(tools: &Tools, backend: Backend, extra: &[&str]) -> Result<Command> {
    let (layout, folder) = folder_of(tools, backend)?;
    let mut command = official(tools, backend, &folder)?;
    command.args(layout.login).args(extra);
    Ok(command)
}

pub fn lock(tools: &Tools, backend: Backend) -> Result<fs::File> {
    folder_of(tools, backend)?;
    let path = tools.accounts.join(format!(".{}.lock", backend.program()));
    let file = files::private_file(OpenOptions::new().write(true).create(true).truncate(false))
        .open(path)?;
    let started = Instant::now();
    while file.try_lock().is_err() {
        ensure!(started.elapsed() < LOCK_LIMIT, Problem::AccountBusy { tool: backend });
        thread::sleep(Duration::from_millis(50));
    }
    Ok(file)
}

pub fn confirm_login(tools: &Tools, backend: Backend) -> Result<bool> {
    let (layout, folder) = folder_of(tools, backend)?;
    let mut command = official(tools, backend, &folder)?;
    command.args(layout.status);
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
    unblock(&stdout)?;
    unblock(&stderr)?;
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
    let source = folder.join(layout.mounted);
    let mut pending: Vec<_> = layout.sessions.iter().map(|path| source.join(path)).collect();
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
        let lasts = if shared(tools, backend) { STATUS_LASTS } else { REJECTION_LASTS };
        know(folder, stamp, false, lasts);
    }
}

pub(crate) async fn expired(tools: &Tools, backend: Backend) -> Option<Problem> {
    let layout = layout(backend)?;
    let folder = tools.accounts.join(layout.folder);
    if read_key(&folder).ok()?.is_some() {
        return None;
    }
    let shared = shared(tools, backend);
    let expired = match shared {
        true => signed_out(backend),
        false => Problem::SessionExpired { tool: backend },
    };
    let now = stamp(&folder, layout);
    let known = {
        let all = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = all.get(&folder).filter(|k| k.stamp == now && k.at.elapsed() < k.lasts);
        known.map(|known| known.valid)
    };
    if let Some(valid) = known {
        return (!valid).then_some(expired);
    }
    let apart: &[&str] = if shared { &[NO_SETTINGS, KEEP_HISTORY] } else { &[] };
    let args = apart.iter().chain(layout.status).map(|&arg| arg.into()).collect();
    let launch = engines::query(tools, backend).ok()?;
    let launch = Launch { args, input: String::new(), acp: None, ..launch };
    let asked = query::run(tools, backend, launch, STATUS_LIMIT, |_| query::Next::Wait).await;
    let Answer { output, errors, code } = asked.ok()?;
    let valid = understand(code, &format!("{output}\n{errors}"))?;
    know(folder.clone(), stamp(&folder, layout), valid, STATUS_LASTS);
    (!valid).then_some(expired)
}

pub fn logout(tools: &Tools, backend: Backend) -> Result<Command> {
    let (layout, folder) = folder_of(tools, backend)?;
    remove_key(&folder)?;
    let mut command = official(tools, backend, &folder)?;
    command.args(layout.logout);
    Ok(command)
}

pub fn key_flag(backend: Backend) -> Option<&'static str> {
    match layout(backend)?.key {
        Key::Flag(flag) => Some(flag),
        Key::Variable(_) => None,
    }
}

pub fn save_key(tools: &Tools, backend: Backend, key: &str) -> Result<()> {
    let (layout, folder) = folder_of(tools, backend)?;
    if let Key::Flag(_) = layout.key {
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};

    use stardust_core::{Engine, PermissionMode};

    use super::*;
    use crate::problem::{failure, said};

    #[test]
    fn the_official_program_keeps_its_own_session() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::simulated(dir.path());
        for (backend, variable, session) in [
            (Backend::Claude, "CLAUDE_CONFIG_DIR", ".credentials.json"),
            (Backend::Codex, "CODEX_HOME", "auth.json"),
            (Backend::Antigravity, "HOME", ".gemini/antigravity-cli/antigravity-oauth-token"),
        ] {
            let error = said(open(&tools, backend).err().unwrap());
            assert!(
                error.ends_with(&format!(": `stardust login {}`", backend.program())),
                "{error}"
            );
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
        let tools = Tools::simulated(dir.path());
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
        let draft = tools.claude.path.with_extension("draft");
        fs::write(&draft, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&draft, fs::Permissions::from_mode(0o700)).unwrap();
        let copied = Command::new("cp").args([&draft, &tools.claude.path]).status();
        assert!(copied.unwrap().success());
    }

    #[test]
    fn the_key_survives_until_the_login_is_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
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
    fn only_claude_uses_the_session_of_the_computer_and_never_over_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
        assert!(!shared(&tools, Backend::Claude));
        tools.shares_sessions = true;
        assert_eq!(Backend::ALL.map(|b| shared(&tools, b)).iter().filter(|s| **s).count(), 1);
        assert!(matches!(open(&tools, Backend::Claude), Ok(Account::Shared)));
        assert!(open(&tools, Backend::Codex).is_err());

        let engine = Engine::new(Backend::Claude, None);
        let launched = |mode| engines::launch(&tools, &engine, mode, "", "");
        let refused = failure(launched(PermissionMode::Sandbox).err().unwrap());
        assert_eq!(refused.sandbox_needs_account(), Some(Backend::Claude));
        let launch = launched(PermissionMode::Ask).unwrap();
        assert!(launch.shared_session && !launch.without_keychain && launch.account.is_none());
        assert!(launch.args.iter().any(|arg| arg == NO_SETTINGS));
        assert!(launch.env.iter().all(|(name, _)| !CLAUDE_FOLDERS.contains(name)));

        save_key(&tools, Backend::Claude, "sk-12345678").unwrap();
        assert!(!shared(&tools, Backend::Claude));
        logout(&tools, Backend::Claude).unwrap();
        assert!(shared(&tools, Backend::Claude));
        let session = tools.accounts.join("claude/.claude/.credentials.json");
        fs::write(&session, "x").unwrap();
        assert!(matches!(open(&tools, Backend::Claude), Ok(Account::Session(_))));
        let sandbox = engines::launch(&tools, &engine, PermissionMode::Sandbox, "", "").unwrap();
        assert!(!sandbox.shared_session && !sandbox.args.iter().any(|arg| arg == NO_SETTINGS));
    }

    #[test]
    fn the_settings_of_the_person_are_not_read_as_those_of_a_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
        (tools.shares_sessions, tools.home) = (true, files::real(dir.path()).unwrap());
        let project = dir.path().join("proyecto");
        fs::create_dir(&project).unwrap();
        let home = dir.path().join("enlace");
        symlink(dir.path(), &home).unwrap();
        for (folder, sources) in
            [(&project, PROJECT_SETTINGS), (&home, NO_SETTINGS), (&tools.home, NO_SETTINGS)]
        {
            let mut launch = engines::query(&tools, Backend::Claude).unwrap();
            read_project(&tools, &mut launch, [&project, folder]);
            assert!(launch.args.iter().any(|arg| arg == sources), "{folder:?}");
        }
    }

    #[tokio::test]
    async fn the_computer_is_asked_apart_from_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
        tools.shares_sessions = true;
        let told = dir.path().join("dicho");
        let status = |signed_in: bool| {
            let out = told.display();
            let code = u8::from(!signed_in);
            format!(
                "echo \"$* [$CLAUDE_CONFIG_DIR] $HOME\" > {out}; echo '{{\"loggedIn\": {signed_in}}}'; exit {code}"
            )
        };
        script(&mut tools, dir.path(), &status(false));
        let missing = expired(&tools, Backend::Claude).await;
        assert!(matches!(missing, Some(Problem::SignedOut { .. })), "{missing:?}");
        let home = std::env::var("HOME").unwrap();
        let expected = format!("{NO_SETTINGS} {KEEP_HISTORY} auth status --json [] {home}\n");
        assert_eq!(fs::read_to_string(&told).unwrap(), expected);
        KNOWN.lock().unwrap().remove(&tools.accounts.join("claude"));
        script(&mut tools, dir.path(), &status(true));
        assert_eq!(expired(&tools, Backend::Claude).await, None);
        assert!(!tools.accounts.join("claude").exists());
    }

    #[test]
    fn no_other_way_to_pay_reaches_the_session_of_the_computer() {
        for name in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CONFIG_DIR",
        ] {
            assert!(is_foreign(name), "{name}");
        }
        assert!(!is_foreign("PATH") && !is_foreign("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"));
    }

    #[test]
    fn a_status_that_says_too_much_does_not_get_stuck() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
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
        let mut tools = Tools::simulated(dir.path());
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
        let mut tools = Tools::simulated(dir.path());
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
            let tools = Tools::simulated(dir.path());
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
        let tools = Tools::simulated(dir.path());
        let first = lock(&tools, Backend::Claude).unwrap();
        lock(&tools, Backend::Codex).unwrap();
        assert!(said(lock(&tools, Backend::Claude).unwrap_err()).contains("otra ventana"));
        drop(first);
        lock(&tools, Backend::Claude).unwrap();
    }

    #[test]
    fn links_left_by_an_agent_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let tools = Tools::simulated(dir.path());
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

    #[test]
    fn each_agent_signs_in_in_its_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::simulated(dir.path());
        script(&mut tools, dir.path(), &format!("echo \"$*\" > {}/dicho", dir.path().display()));
        let program = tools.claude.path.clone();
        for tool in [&mut tools.codex, &mut tools.antigravity, &mut tools.opencode] {
            tool.path = program.clone();
        }
        let args = |command: &Command| {
            let args: Vec<_> = command.get_args().map(|arg| arg.to_str().unwrap()).collect();
            args.join(" ")
        };
        for (backend, folder, lock_name, [login_args, status_args, logout_args], envs, own_key) in [
            (
                Backend::Claude,
                "claude",
                ".claude.lock",
                ["auth login --x", "auth status --json", "auth logout"],
                &[
                    ("ANTHROPIC_API_KEY", None),
                    ("ANTHROPIC_AUTH_TOKEN", None),
                    ("ANTHROPIC_CONFIG_DIR", Some("/.anthropic")),
                    ("CLAUDE_CODE_OAUTH_TOKEN", None),
                    ("CLAUDE_CONFIG_DIR", Some("/.claude")),
                ][..],
                false,
            ),
            (
                Backend::Codex,
                "codex",
                ".codex.lock",
                ["login --x", "login status", "logout"],
                &[("CODEX_HOME", Some(""))],
                true,
            ),
            (
                Backend::Antigravity,
                "antigravity",
                ".agy.lock",
                ["acp --login --x", "login --status", "logout"],
                &[
                    ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", Some("true")),
                    ("DISPLAY", None),
                    ("HOME", Some("")),
                    ("WAYLAND_DISPLAY", None),
                ],
                false,
            ),
        ] {
            drop(lock(&tools, backend).unwrap());
            assert!(tools.accounts.join(lock_name).is_file());
            let saved = save_key(&tools, backend, "sk-12345678").map_err(said);
            assert_eq!(saved.is_err(), own_key, "{saved:?}");
            let command = login(&tools, backend, &["--x"]).unwrap();
            assert_eq!(args(&command), login_args);
            let folder = tools.accounts.join(folder);
            let folder = folder.to_str().unwrap();
            let told: Vec<_> = command
                .get_envs()
                .filter(|(name, _)| *name != "PATH")
                .map(|(name, value)| (name.to_str().unwrap(), value.map(|v| v.to_str().unwrap())))
                .collect();
            let expected = envs.iter().map(|(name, value)| {
                let value = value.map(|value| match value {
                    "true" => value.to_owned(),
                    inside => format!("{folder}{inside}"),
                });
                (*name, value)
            });
            let expected: Vec<_> = expected.collect();
            assert!(told.iter().copied().eq(expected.iter().map(|(n, v)| (*n, v.as_deref()))));
            assert!(confirm_login(&tools, backend).unwrap());
            let asked = fs::read_to_string(dir.path().join("dicho")).unwrap();
            assert_eq!(asked.trim(), status_args);
            assert_eq!(args(&logout(&tools, backend).unwrap()), logout_args);
        }
        let refused = [
            login(&tools, Backend::Opencode, &[]).map(drop),
            logout(&tools, Backend::Opencode).map(drop),
            lock(&tools, Backend::Opencode).map(drop),
            save_key(&tools, Backend::Opencode, "sk-12345678"),
        ];
        for refused in refused {
            assert!(said(refused.unwrap_err()).contains("opencode auth login"));
        }
    }
}
