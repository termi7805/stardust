use std::{
    ffi::OsString,
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::Backend;

use crate::Tools;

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
    sessions: &[".gemini/antigravity-cli/antigravity-oauth-token"],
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
    let layout = layout(backend).context("esta herramienta no usa una cuenta propia")?;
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
        "falta iniciar sesión en {} para Stardust. Se hace una vez y con su propio programa, en \
         una terminal: `{} login {}`",
        backend.label(),
        command().display(),
        name(backend)
    );
    let source = folder.join(layout.mounted);
    prepare(&source, layout)?;
    let Layout { target, own, fixed, .. } = layout;
    Ok(Account::Session(Mount { source, target, own, fixed }))
}

fn command() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name("stardust"));
    beside.filter(|path| path.is_file()).unwrap_or_else(|| "stardust".into())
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
                Err(e).with_context(|| format!("no se puede crear {}", path.display()))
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
            Err(e) => return Err(e).context("no se puede preparar la carpeta de la cuenta"),
        }
    }
    Ok(())
}

fn altered(path: &Path) -> String {
    format!(
        "{} no es lo que debería: puede haberlo cambiado un agente. Revísalo, borra esa carpeta de \
         cuenta y vuelve a iniciar sesión",
        path.display()
    )
}

fn read_key(folder: &Path) -> Result<Option<String>> {
    match fs::read_to_string(folder.join(KEY)) {
        Ok(key) => Ok(Some(key)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("no se puede leer la clave de API guardada"),
    }
}

fn folder_of(tools: &Tools, backend: Backend) -> Result<(&'static Layout, PathBuf)> {
    let layout = layout(backend)
        .context("OpenCode usa las claves de API que le pongas con `opencode auth login`")?;
    let path = &tools.program(backend).path;
    ensure!(path.exists(), "{} no está instalado", backend.label());
    let folder = tools.accounts.join(layout.folder);
    DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let meta = folder.symlink_metadata()?;
    ensure!(meta.is_dir() && meta.mode() & 0o077 == 0, "{} debe ser privada", folder.display());
    let mounted = folder.join(layout.mounted);
    DirBuilder::new().recursive(true).mode(0o700).create(&mounted)?;
    prepare(&mounted, layout)?;
    Ok((layout, folder))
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
        }
        Backend::Opencode => {}
    }
    command
}

pub fn login(tools: &Tools, backend: Backend, extra: &[&str]) -> Result<Command> {
    let (_, folder) = folder_of(tools, backend)?;
    remove_key(&folder)?;
    let mut command = official(tools, backend, &folder);
    match backend {
        Backend::Claude => command.args(["auth", "login"]),
        Backend::Codex => command.arg("login"),
        _ => command.args(["login", "--no-browser"]),
    };
    command.args(extra);
    Ok(command)
}

pub fn logout(tools: &Tools, backend: Backend) -> Result<Command> {
    let (_, folder) = folder_of(tools, backend)?;
    remove_key(&folder)?;
    let mut command = official(tools, backend, &folder);
    match backend {
        Backend::Claude => command.args(["auth", "logout"]),
        _ => command.arg("logout"),
    };
    Ok(command)
}

pub fn save_key(tools: &Tools, backend: Backend, key: &str) -> Result<()> {
    let (layout, folder) = folder_of(tools, backend)?;
    if layout.key.is_none() {
        bail!("{} guarda él mismo la clave: usa su propia opción", backend.label());
    }
    let key = key.trim();
    let valid = (8..=500).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic());
    ensure!(valid, "eso no parece una clave de API");
    let mut file = tempfile::Builder::new().prefix(".clave-").tempfile_in(&folder)?;
    file.write_all(key.as_bytes())?;
    file.persist(folder.join(KEY)).context("no se puede guardar la clave")?;
    Ok(())
}

fn remove_key(folder: &Path) -> Result<()> {
    match fs::remove_file(folder.join(KEY)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).context("no se puede quitar la clave"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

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
            let error = open(&tools, backend).err().unwrap().to_string();
            assert!(error.contains(&format!("login {}`", name(backend))), "{error}");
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
        assert!(open(&tools, Backend::Codex).err().unwrap().to_string().contains("agente"));
        fs::remove_file(folder.join("rules")).unwrap();
        fs::remove_file(folder.join("config.toml")).unwrap();
        symlink(outside.join("nuevo"), folder.join("config.toml")).unwrap();
        assert!(open(&tools, Backend::Codex).is_err() && !outside.join("nuevo").exists());
    }
}
