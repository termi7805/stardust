//! `systemd-run` (límites) + `bwrap` (aislamiento) + Landlock (sockets abstractos).

use std::{
    ffi::{OsStr, OsString},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use landlock::{CompatLevel, Compatible, Ruleset, RulesetAttr, RulesetStatus, Scope};
use tempfile::NamedTempFile;
use tokio::{process::Child, runtime::Handle, sync::oneshot};

use crate::run::RunRequest;

/// Programas y rutas del equipo. Se pueden cambiar para las pruebas.
#[derive(Clone, Debug)]
pub struct Tools {
    pub claude: PathBuf,
    pub credentials: PathBuf,
    pub bwrap: PathBuf,
    pub systemd_run: PathBuf,
    pub home: PathBuf,
    /// Directorio privado en memoria para la credencial temporal.
    pub runtime_dir: PathBuf,
}

impl Tools {
    pub fn detect() -> Result<Self> {
        let dir = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .with_context(|| format!("falta la variable {key}"))
        };
        let home = dir("HOME")?.canonicalize()?;
        let config = dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| home.join(".claude"));
        let claude = [home.join(".local/bin/claude"), "/usr/local/bin/claude".into()]
            .into_iter()
            .find(|p| p.exists())
            .unwrap_or_else(|| "/usr/bin/claude".into());
        Ok(Self {
            claude,
            credentials: config.join(".credentials.json"),
            bwrap: "/usr/bin/bwrap".into(),
            systemd_run: "/usr/bin/systemd-run".into(),
            home,
            runtime_dir: dir("XDG_RUNTIME_DIR")?,
        })
    }
}

/// Herramientas de desarrollo de `$HOME` visibles en solo lectura. Nada de esto debe contener
/// credenciales: de `~/.cargo`, por ejemplo, no se monta `credentials.toml`.
const HOME_TOOLS: &[&str] = &[
    ".cargo/bin",
    ".rustup",
    ".local/bin",
    ".local/lib",
    ".local/share/claude/versions",
    ".nvm/versions",
    ".bun/bin",
    ".deno/bin",
    "go/bin",
];

const SYSTEM_PATH: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// `PATH` del daemon, limitado a lo que existe dentro del sandbox.
fn path_variable(home: &Path) -> Result<OsString> {
    let tools: Vec<PathBuf> = HOME_TOOLS.iter().map(|t| home.join(t)).collect();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut path: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|p| tools.iter().any(|t| p.starts_with(t)))
        .chain([home.join(".cargo/bin"), home.join(".local/bin")])
        .chain(SYSTEM_PATH.iter().map(PathBuf::from))
        .collect();
    let mut seen = std::collections::HashSet::new();
    path.retain(|p| seen.insert(p.clone()));
    Ok(std::env::join_paths(path)?)
}

fn unit(name: &str) -> String {
    format!("stardust-{name}.scope")
}

/// Partes del directorio git común que se montan. Quedan fuera las que pueden llevar secretos o
/// URLs con token: `logs`, `modules`, `hooks`, `FETCH_HEAD`, el índice del usuario…
const GIT_PARTS: &[&str] =
    &["HEAD", "objects", "refs", "packed-refs", "reftable", "shallow", "info"];

/// Fichero temporal 0600 que se borra al soltarlo.
pub fn private_file(dir: &Path) -> Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix("stardust-")
        .tempfile_in(dir)
        .context("no se pudieron preparar los ficheros privados del sandbox")
}

/// Orden completa y ficheros que deben existir mientras corre. `credentials` solo se monta en los
/// agentes.
pub async fn command(
    tools: &Tools,
    request: &RunRequest,
    credentials: Option<&Path>,
    program: &[OsString],
) -> Result<(Command, Vec<NamedTempFile>)> {
    let valid = (1..=150).contains(&request.name.len())
        && request.name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    ensure!(valid, "nombre de intento no válido: {:?}", request.name);
    ensure!(
        tools.bwrap.is_file(),
        "falta bubblewrap ({}): sin sandbox no se ejecuta nada",
        tools.bwrap.display()
    );
    ensure!(
        tools.systemd_run.is_file(),
        "falta systemd-run ({}): sin límites no se ejecuta nada",
        tools.systemd_run.display()
    );

    let home = &tools.home;
    let repo = request.repo.canonicalize().context("no se puede abrir el repositorio")?;
    let common = crate::git::common_dir(&repo).await?;
    let worktree = request.worktree.canonicalize().context("no se puede abrir el worktree")?;
    let git_dir = crate::git::git_dir_of(&common, &worktree)?
        .context("el worktree no pertenece al repositorio")?;
    let link = worktree.join(".git");
    ensure!(
        link.symlink_metadata().is_ok_and(|m| m.is_file()),
        "el archivo .git del worktree no es válido"
    );
    for (path, name) in [(&repo, "repositorio"), (&common, "repositorio"), (&worktree, "worktree")]
    {
        ensure!(!home.starts_with(path), "el {name} no puede contener la carpeta personal");
        ensure!(!tools.runtime_dir.starts_with(path), "el {name} contiene XDG_RUNTIME_DIR");
    }
    ensure!(
        !repo.starts_with(&worktree) && !common.starts_with(&worktree),
        "el worktree no puede contener el repositorio"
    );

    let mut cmd = Command::new(&tools.systemd_run);
    cmd.args(["--user", "--scope", "--quiet", "--collect"])
        .arg(format!("--unit={}", unit(&request.name)))
        // Sin esto la descripción sería la orden entera, visible en el journal.
        .arg(format!("--description=Stardust {}", request.name))
        .arg(format!("--property=MemoryMax={}M", request.limits.memory_mb))
        .arg("--property=MemorySwapMax=0")
        .arg(format!("--property=TasksMax={}", request.limits.max_tasks))
        .arg("--property=KillSignal=SIGKILL")
        // Respaldo por si el daemon muere sin poder limpiar.
        .arg(format!("--property=RuntimeMaxSec={}", request.limits.timeout_secs.saturating_add(60)))
        .arg("--")
        .arg(&tools.bwrap)
        .args(["--unshare-user", "--disable-userns", "--unshare-pid", "--unshare-ipc"])
        .args(["--unshare-uts", "--unshare-cgroup", "--die-with-parent", "--new-session"])
        .args(["--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc"]);
    for dir in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
        let path = Path::new("/").join(dir);
        if let Ok(target) = path.read_link() {
            cmd.arg("--symlink").arg(target).arg(path);
        } else if path.is_dir() {
            cmd.arg("--ro-bind").arg(&path).arg(&path);
        }
    }
    // Suele ser un enlace a /run, que no existe dentro.
    if let Ok(resolv) = Path::new("/etc/resolv.conf").canonicalize()
        && !resolv.starts_with("/etc")
    {
        cmd.arg("--ro-bind").arg(&resolv).arg(&resolv);
    }
    cmd.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/var/tmp"]);
    cmd.arg("--tmpfs").arg(home);
    for tool in HOME_TOOLS {
        let path = home.join(tool);
        cmd.arg("--ro-bind-try").arg(&path).arg(&path);
    }
    // Permite compilar con lo ya descargado; lo nuevo va a una capa temporal.
    let registry = home.join(".cargo/registry");
    if registry.is_dir() {
        cmd.arg("--overlay-src").arg(&registry).arg("--tmp-overlay").arg(&registry);
    }
    // Del repositorio original solo se ve el historial, nunca los archivos de su checkout.
    let mut hidden = vec![&common];
    if !repo.starts_with(&common) {
        hidden.insert(0, &repo);
    }
    for path in &hidden {
        cmd.arg("--tmpfs").arg(path);
    }
    for part in GIT_PARTS {
        let path = common.join(part);
        cmd.arg("--ro-bind-try").arg(&path).arg(&path);
    }
    cmd.arg("--ro-bind").arg(&git_dir).arg(&git_dir);
    let mut configs = vec![];
    for path in
        [common.join("config"), common.join("config.worktree"), git_dir.join("config.worktree")]
    {
        if path.exists() {
            let mut file = private_file(&tools.runtime_dir)?;
            file.write_all(crate::git::safe_config(&path).await?.as_bytes())?;
            cmd.arg("--ro-bind").arg(file.path()).arg(&path);
            configs.push(file);
        }
    }
    if let Some(credentials) = credentials {
        let claude = tools.claude.canonicalize().context("no se encuentra Claude Code")?;
        let config = home.join(".claude");
        cmd.arg("--ro-bind").arg(&claude).arg(&claude);
        cmd.args(["--perms", "0700", "--dir"]).arg(&config);
        cmd.arg("--ro-bind").arg(credentials).arg(config.join(".credentials.json"));
    }
    cmd.arg("--bind").arg(&worktree).arg(&worktree);
    cmd.arg("--ro-bind").arg(&link).arg(&link);
    for path in hidden {
        cmd.arg("--remount-ro").arg(path);
    }
    cmd.args(["--remount-ro", "/", "--chdir"]).arg(&worktree).arg("--clearenv");

    let user = std::env::var_os("USER").unwrap_or_else(|| "stardust".into());
    let path = path_variable(home)?;
    let mut env: Vec<(&str, &OsStr)> = vec![
        ("HOME", home.as_os_str()),
        ("PATH", &path),
        ("USER", &user),
        ("LOGNAME", &user),
        ("SHELL", OsStr::new("/bin/sh")),
        ("LANG", OsStr::new("C.UTF-8")),
        ("TERM", OsStr::new("dumb")),
        ("TMPDIR", OsStr::new("/tmp")),
        ("GIT_OPTIONAL_LOCKS", OsStr::new("0")),
        ("GIT_TERMINAL_PROMPT", OsStr::new("0")),
    ];
    let config = home.join(".claude");
    if credentials.is_some() {
        env.push(("CLAUDE_CONFIG_DIR", config.as_os_str()));
        env.extend(crate::claude::ENV.iter().map(|(k, v)| (*k, OsStr::new(*v))));
    }
    for (key, value) in env {
        cmd.arg("--setenv").arg(key).arg(value);
    }
    cmd.arg("--").args(program);
    Ok((cmd, configs))
}

/// Mantiene viva la unidad. Al soltarlo, por cualquier motivo, un hilo mata todo el árbol.
pub struct Guard {
    stop: mpsc::Sender<()>,
    done: oneshot::Receiver<Result<()>>,
}

impl Guard {
    /// Detiene la unidad y espera hasta que no queda ningún proceso.
    pub async fn finish(self) -> Result<()> {
        drop(self.stop);
        self.done.await.context("el hilo del sandbox terminó de forma inesperada")?
    }
}

/// Lanza la orden desde un hilo propio que vive tanto como ella, porque Landlock se hereda del
/// hilo que lanza y `--die-with-parent` mata a `bwrap` cuando ese hilo termina.
pub async fn spawn(command: Command, name: &str) -> Result<(Child, Guard)> {
    let handle = Handle::current();
    let unit = unit(name);
    let (child_tx, child_rx) = oneshot::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let (done_tx, done) = oneshot::channel();
    thread::Builder::new().name("stardust-sandbox".into()).spawn(move || {
        let runtime = handle.enter();
        let child = restrict().and_then(|()| {
            tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()
                .context("no se pudo arrancar el sandbox")
        });
        drop(runtime);
        let started = child.is_ok();
        // Si ya nadie espera, el proceso se suelta y muere aquí mismo.
        let _ = child_tx.send(child);
        if started {
            let _ = stopped.recv();
            let _ = done_tx.send(stop_unit(&unit));
        }
    })?;
    let child = child_rx.await.context("el hilo del sandbox terminó de forma inesperada")??;
    Ok((child, Guard { stop, done }))
}

/// La red es compartida, y con ella los sockets abstractos del equipo. El de X11 suele aceptar
/// al usuario local sin más: sin esta barrera un agente podría controlar el escritorio.
fn restrict() -> Result<()> {
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .scope(Scope::AbstractUnixSocket)
        .and_then(|r| r.create())
        .and_then(|r| r.restrict_self())
        .context("el kernel no permite aislar los sockets abstractos (hace falta Linux 6.12)")?;
    ensure!(status.ruleset == RulesetStatus::FullyEnforced, "Landlock no está activo");
    Ok(())
}

/// Quien llama ya ha matado el proceso inicial, así que la unidad no puede aparecer después.
fn stop_unit(unit: &str) -> Result<()> {
    let systemctl = |args: &[&str]| {
        Command::new("/usr/bin/systemctl")
            .arg("--user")
            .args(args)
            .args(["--", unit])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("no se pudo ejecutar systemctl")
    };
    // Falla si la unidad ya no existe, que es lo normal al terminar bien.
    systemctl(&["stop"])?;
    for _ in 0..100 {
        let state = systemctl(&["show", "--property=ActiveState", "--value"])?.stdout;
        if state.trim_ascii() == b"inactive" {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("no se pudo confirmar que {unit} haya terminado")
}
