//! `systemd-run` (límites) + `pasta` (red) + `bwrap` (aislamiento) + seccomp.
//!
//! Seccomp lo aplica `bwrap`: puesto antes, su `no_new_privs` impediría a pasta, que AppArmor suele
//! confinar, lanzar nada.

use std::{
    ffi::{OsStr, OsString},
    fs::DirBuilder,
    io::{ErrorKind, Write},
    net::Ipv4Addr,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{getgid, getuid};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use stardust_core::Backend;
use tempfile::NamedTempFile;
use tokio::{process::Child, runtime::Handle, sync::oneshot};

use crate::engines::Launch;

/// Programas y rutas del equipo. Se pueden cambiar para las pruebas.
#[derive(Clone, Debug)]
pub struct Tools {
    pub claude: Program,
    pub codex: Program,
    pub opencode: Program,
    pub antigravity: Program,
    pub bwrap: PathBuf,
    /// Red propia con salida a Internet.
    pub pasta: PathBuf,
    pub systemd_run: PathBuf,
    pub home: PathBuf,
    /// Donde las herramientas guardan la cuenta que usan aquí. Ver [`crate::accounts`].
    pub accounts: PathBuf,
    /// Las claves de API que la persona ha puesto en OpenCode.
    pub opencode_keys: PathBuf,
    /// Directorio privado en memoria para los ficheros temporales con secretos.
    pub runtime_dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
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
        let mut places = vec![home.join(".local/bin"), "/usr/local/bin".into(), "/usr/bin".into()];
        places.extend([home.join(".opencode/bin"), home.join(".bun/bin")]);
        // Lo instalado con npm está en la versión de node que use el usuario.
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        places.extend(std::env::split_paths(&inherited).filter(|p| p.is_absolute()));
        let program = |name: &str| Program {
            path: places
                .iter()
                .map(|dir| dir.join(name))
                .find(|p| p.exists())
                .unwrap_or_else(|| Path::new("/usr/bin").join(name)),
        };
        let data = dir("XDG_DATA_HOME").unwrap_or_else(|_| home.join(".local/share"));
        Ok(Self {
            claude: program("claude"),
            codex: program("codex"),
            opencode: program("opencode"),
            antigravity: program("agy"),
            accounts: data.join("stardust/cuentas"),
            opencode_keys: data.join("opencode/auth.json"),
            bwrap: "/usr/bin/bwrap".into(),
            pasta: "/usr/bin/pasta".into(),
            systemd_run: "/usr/bin/systemd-run".into(),
            home,
            runtime_dir: dir("XDG_RUNTIME_DIR")?,
        })
    }

    pub(crate) fn program(&self, backend: Backend) -> &Program {
        match backend {
            Backend::Claude => &self.claude,
            Backend::Codex => &self.codex,
            Backend::Opencode => &self.opencode,
            Backend::Antigravity => &self.antigravity,
        }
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

/// Red del sandbox: 192.0.2.0/29 está reservada para documentación, así que no tapa nada real.
/// Solo IPv4. Sin reenvío de puertos en ningún sentido ni direcciones que lleven al equipo, salvo
/// `DNS`, que pasta traduce a su servidor de nombres y solo en los puertos de DNS.
const PASTA: &[&str] = &[
    "--quiet",
    "--foreground",
    "--ipv4-only",
    "--config-net",
    "--ns-ifname=red0",
    "--address=192.0.2.1",
    "--netmask=29",
    "--gateway=192.0.2.2",
    "--dns-forward=192.0.2.3",
    "--no-map-gw",
    "--map-host-loopback=none",
    "--map-guest-addr=none",
    "--tcp-ports=none",
    "--udp-ports=none",
    "--tcp-ns=none",
    "--udp-ns=none",
    "--no-dhcp",
    "--no-dhcpv6",
    "--no-ndp",
    "--no-ra",
];
const RESOLV_CONF: &[u8] = b"nameserver 192.0.2.3\n";

/// Redes privadas y especiales. Pasta conecta desde el equipo: sin esto se llegaría a sus propias
/// direcciones, a los contenedores y a la red local.
const PRIVATE: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/3",
];

/// Primer proceso de un espacio de PID que incluye a pasta: al morir se lleva todo. Pasta pierde
/// la señal de muerte del padre al cambiar de usuario, así que no puede ser ella.
const NET_SCRIPT: &str = r#""$@"; exit $?"#;

/// Corre como administrador de la red del sandbox, no del equipo, y solo hasta lanzar `bwrap`. El
/// agente no tiene privilegios sobre ella y no puede quitar las rutas.
const RUN_SCRIPT: &str = r#"
options=$1 status=$2 filter=$3 ip=$4 blocked=$5 bwrap=$6
shift 6
for net in $blocked; do
    "$ip" route add unreachable "$net" || exit 1
done
"$bwrap" --args 9 --json-status-fd 8 --seccomp 7 -- "$@" \
    9< "$options" 8>> "$status" 7< "$filter"
echo "{\"bwrap\": $?}" >> "$status"
"#;

/// Direcciones IPv4 del equipo que no son de una red privada.
fn public_addresses() -> Result<Vec<String>> {
    let table = std::fs::read_to_string("/proc/net/fib_trie").context("no se ven las redes")?;
    Ok(parse_local(&table))
}

fn parse_local(table: &str) -> Vec<String> {
    let (mut last, mut found) = ("", vec![]);
    for line in table.lines() {
        if let Some(address) = line.trim_start().strip_prefix("|-- ") {
            last = address;
        } else if line.trim() == "/32 host LOCAL" {
            let private = last.parse().is_ok_and(|a: Ipv4Addr| {
                a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified()
                    // 100.64.0.0/10, la de las VPN como Tailscale.
                    || (a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64)
            });
            if !private && !found.contains(&last.to_owned()) {
                found.push(last.to_owned());
            }
        }
    }
    found
}

fn unit(name: &str) -> String {
    format!("stardust-{name}.scope")
}

/// Partes del directorio git común que se montan. Quedan fuera las que pueden llevar secretos o
/// URLs con token: `logs`, `modules`, `hooks`, `FETCH_HEAD`, el índice del usuario…
const GIT_PARTS: &[&str] =
    &["HEAD", "objects", "refs", "packed-refs", "reftable", "shallow", "info"];

/// Donde el sandbox ve la orden que ejecuta: en los argumentos la leería cualquier usuario.
pub const SCRIPT: &str = "/run/stardust/orden";

/// Directorio 0700 propio para los ficheros temporales con secretos.
fn private_dir(tools: &Tools) -> Result<PathBuf> {
    let dir = tools.runtime_dir.join("stardust-sandbox");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e)?,
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "{} debe ser un directorio privado",
        dir.display()
    );
    Ok(dir)
}

/// Borra los ficheros privados que dejó un daemon muerto de golpe. Hay que llamarla al arrancar,
/// antes de lanzar nada.
pub fn cleanup_stale(tools: &Tools) -> Result<()> {
    for entry in std::fs::read_dir(private_dir(tools)?)? {
        std::fs::remove_file(entry?.path())?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub memory_mb: u64,
    pub max_tasks: u32,
    pub timeout_secs: u64,
}

/// Un sandbox por montar. Empieza sin red, sin `$HOME` y con el sistema en solo lectura.
pub struct Sandbox {
    tools: Tools,
    unit: String,
    quota: Quota,
    args: Vec<OsString>,
    /// Deben existir mientras corre el proceso.
    files: Vec<NamedTempFile>,
    network: bool,
}

impl Sandbox {
    pub fn new(tools: &Tools, name: &str, quota: Quota) -> Result<Self> {
        let valid = (1..=150).contains(&name.len())
            && name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        ensure!(valid, "nombre de intento no válido: {name:?}");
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
        for (path, package) in
            [("/usr/bin/setpriv", "util-linux"), ("/usr/bin/unshare", "util-linux")]
        {
            ensure!(Path::new(path).is_file(), "falta {path}: instala el paquete `{package}`");
        }
        let mut new = Self {
            tools: tools.clone(),
            unit: unit(name),
            quota,
            args: vec![],
            files: vec![],
            network: false,
        };
        // Junto a pasta el usuario sería root de su espacio; dentro vuelve a ser el de siempre.
        new.args([OsStr::new("--uid"), getuid().to_string().as_ref()]);
        new.args([OsStr::new("--gid"), getgid().to_string().as_ref()]);
        new.args(["--unshare-user", "--disable-userns", "--unshare-pid", "--unshare-ipc"]);
        new.args(["--unshare-uts", "--unshare-cgroup", "--die-with-parent", "--new-session"]);
        new.args(["--clearenv", "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc"]);
        for dir in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
            let path = Path::new("/").join(dir);
            if let Ok(target) = path.read_link() {
                new.args([OsStr::new("--symlink"), target.as_os_str(), path.as_os_str()]);
            } else if path.is_dir() {
                new.bind("--ro-bind", &path);
            }
        }
        new.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/var/tmp"]);
        for (key, value) in [
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "C.UTF-8"),
            ("TERM", "dumb"),
            ("TMPDIR", "/tmp"),
            ("SHELL", "/bin/sh"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ] {
            new.env(key, value);
        }
        Ok(new)
    }

    pub fn args<A: AsRef<OsStr>>(&mut self, args: impl IntoIterator<Item = A>) {
        self.args.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
    }

    pub fn env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.args([OsStr::new("--setenv"), OsStr::new(key), value.as_ref()]);
    }

    /// Monta `path` en la misma ruta.
    pub fn bind(&mut self, kind: &str, path: &Path) {
        self.args([OsStr::new(kind), path.as_os_str(), path.as_os_str()]);
    }

    /// Monta para escribir `own`, una carpeta de la sesión o de la cuenta, en `target`.
    pub fn keep(&mut self, own: &Path, target: &Path) {
        self.args([OsStr::new("--bind"), own.as_os_str(), target.as_os_str()]);
    }

    /// Fichero de solo lectura con este contenido. Fuera es un temporal 0600 que se borra al
    /// terminar.
    pub fn file(&mut self, content: &[u8], target: &Path) -> Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix("stardust-")
            .tempfile_in(private_dir(&self.tools)?)
            .context("no se pudieron preparar los ficheros privados del sandbox")?;
        file.write_all(content)?;
        self.args([OsStr::new("--ro-bind"), file.path().as_os_str(), target.as_os_str()]);
        self.files.push(file);
        Ok(())
    }

    /// Salida a Internet y `$HOME` vacío con las herramientas de desarrollo en solo lectura.
    pub fn developer(&mut self) -> Result<()> {
        self.network = true;
        // Suele ser un enlace a /run, que no existe dentro.
        let resolv = Path::new("/etc/resolv.conf").canonicalize();
        self.file(RESOLV_CONF, &resolv.unwrap_or_else(|_| "/etc/resolv.conf".into()))?;
        let home = self.tools.home.clone();
        self.args([OsStr::new("--tmpfs"), home.as_os_str()]);
        for tool in HOME_TOOLS {
            self.bind("--ro-bind-try", &home.join(tool));
        }
        // Permite compilar con lo ya descargado; lo nuevo va a una capa temporal.
        let registry = home.join(".cargo/registry");
        if registry.is_dir() {
            self.args([OsStr::new("--overlay-src"), registry.as_os_str()]);
            self.args([OsStr::new("--tmp-overlay"), registry.as_os_str()]);
        }
        let user = std::env::var_os("USER").unwrap_or_else(|| "stardust".into());
        self.env("HOME", &home);
        self.env("PATH", path_variable(&home)?);
        self.env("USER", &user);
        self.env("LOGNAME", &user);
        Ok(())
    }

    /// Herramienta de agente con su cuenta, que solo ve ella.
    pub fn agent(&mut self, program: &Path, launch: &Launch) -> Result<()> {
        self.bind("--ro-bind", program);
        let home = self.tools.home.clone();
        if let Some(account) = &launch.account {
            let target = home.join(account.target);
            self.keep(&account.source, &target);
            for own in account.own {
                self.args([OsStr::new("--tmpfs"), target.join(own).as_os_str()]);
            }
            for (path, content) in account.fixed {
                self.file(content.as_bytes(), &target.join(path))?;
            }
        }
        for (target, content) in &launch.files {
            let target = home.join(target);
            let parent = target.parent().context("ruta no válida")?;
            self.args([
                OsStr::new("--perms"),
                OsStr::new("0700"),
                OsStr::new("--dir"),
                parent.as_os_str(),
            ]);
            self.file(content, &target)?;
        }
        for (key, value) in &launch.env {
            self.env(key, value);
        }
        Ok(())
    }

    /// Monta el worktree y, en solo lectura, el historial del que depende. Del repositorio
    /// original nunca se ven los archivos de su checkout ni su configuración.
    pub async fn worktree(&mut self, repo: &Path, worktree: &Path, writable: bool) -> Result<()> {
        let repo = repo.canonicalize().context("no se puede abrir el repositorio")?;
        let common = crate::git::common_dir(&repo).await?;
        let worktree = worktree.canonicalize().context("no se puede abrir el worktree")?;
        let git_dir = crate::git::git_dir_of(&common, &worktree)?
            .context("el worktree no pertenece al repositorio")?;
        let link = worktree.join(".git");
        ensure!(
            link.symlink_metadata().is_ok_and(|m| m.is_file()),
            "el archivo .git del worktree no es válido"
        );
        for (path, name) in
            [(&repo, "repositorio"), (&common, "repositorio"), (&worktree, "worktree")]
        {
            ensure!(
                !self.tools.home.starts_with(path),
                "el {name} no puede contener la carpeta personal"
            );
            ensure!(
                !self.tools.runtime_dir.starts_with(path),
                "el {name} contiene XDG_RUNTIME_DIR"
            );
        }
        ensure!(
            !repo.starts_with(&worktree) && !common.starts_with(&worktree),
            "el worktree no puede contener el repositorio"
        );

        let mut hidden = vec![&common];
        if !repo.starts_with(&common) {
            hidden.insert(0, &repo);
        }
        for path in &hidden {
            self.args([OsStr::new("--tmpfs"), path.as_os_str()]);
        }
        for part in GIT_PARTS {
            self.bind("--ro-bind-try", &common.join(part));
        }
        self.bind("--ro-bind", &git_dir);
        for path in
            [common.join("config"), common.join("config.worktree"), git_dir.join("config.worktree")]
        {
            if path.exists() {
                self.file(crate::git::safe_config(&path).await?.as_bytes(), &path)?;
            }
        }
        self.bind(if writable { "--bind" } else { "--ro-bind" }, &worktree);
        self.bind("--ro-bind", &link);
        for path in hidden {
            self.args([OsStr::new("--remount-ro"), path.as_os_str()]);
        }
        self.args([OsStr::new("--chdir"), worktree.as_os_str()]);
        Ok(())
    }

    /// Lanza `program`. La entrada y las salidas las decide quien llama; no recibe ningún otro
    /// descriptor del daemon ni nada de su entorno.
    pub async fn spawn(
        mut self,
        program: &[OsString],
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> Result<Running> {
        if !self.network {
            self.args(["--unshare-net"]);
        }
        self.args(["--remount-ro", "/"]);

        // Las opciones van en un fichero: en los argumentos, las rutas del equipo se leerían en
        // /proc, dentro y fuera del sandbox. bwrap lo cierra antes de ejecutar el programa.
        let create = || {
            tempfile::Builder::new()
                .prefix("stardust-")
                .tempfile_in(private_dir(&self.tools)?)
                .context("no se pudieron preparar los ficheros privados del sandbox")
        };
        let (mut options, status, mut filter) = (create()?, create()?, create()?);
        filter.write_all(&syscall_filter()?)?;
        let mut bytes = vec![];
        for arg in &self.args {
            bytes.extend_from_slice(arg.as_bytes());
            bytes.push(0);
        }
        options.write_all(&bytes)?;

        let mut command = Command::new(&self.tools.systemd_run);
        clean_env(&mut command);
        // El directorio actual del daemon tampoco le importa a nadie.
        command.current_dir("/");
        let Quota { memory_mb, max_tasks, timeout_secs } = self.quota;
        command
            .args(["--user", "--scope", "--quiet", "--collect"])
            .arg(format!("--unit={}", self.unit))
            .arg(format!("--description=Stardust {}", self.unit))
            .arg(format!("--property=MemoryMax={memory_mb}M"))
            .arg("--property=MemorySwapMax=0")
            // Si algo se pasa del tope muere solo ese proceso, y el agente puede seguir. Con el valor
            // por defecto caería todo y el escritorio avisaría de que el equipo no tiene memoria.
            .arg("--property=OOMPolicy=continue")
            .arg(format!("--property=TasksMax={max_tasks}"))
            .arg("--property=KillSignal=SIGKILL")
            // Respaldo por si el daemon muere sin poder limpiar.
            .arg(format!("--property=RuntimeMaxSec={}", timeout_secs.saturating_add(60)))
            .arg("--")
            .args(["/usr/bin/setpriv", "--pdeathsig=KILL", "/usr/bin/unshare", "--user"])
            .args(["--map-current-user", "--pid", "--fork", "--kill-child=KILL", "--mount-proc"])
            .args(["--", "/bin/sh", "-c", NET_SCRIPT, "sh"]);
        let (mut blocked, mut ip) = (String::new(), PathBuf::new());
        if self.network {
            ensure!(
                self.tools.pasta.is_file(),
                "falta pasta ({}): instala el paquete `passt`; sin red aislada no se ejecuta nada",
                self.tools.pasta.display()
            );
            ip = ["/usr/sbin/ip", "/usr/bin/ip", "/sbin/ip"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .context("falta `ip`: instala el paquete `iproute2`")?;
            let own = public_addresses()?;
            blocked = PRIVATE
                .iter()
                .copied()
                .chain(own.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            command.arg(&self.tools.pasta).args(PASTA).arg("--");
        }
        command
            .args(["/bin/sh", "-c", RUN_SCRIPT, "sh"])
            .args([options.path(), status.path(), filter.path(), &ip])
            .arg(blocked)
            .arg(&self.tools.bwrap)
            .args(program)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr);
        let (child, guard) = spawn(command, self.unit).await?;
        let path = status.path().to_owned();
        self.files.extend([options, status, filter]);
        Ok(Running { child, guard, status: path, _files: self.files })
    }
}

/// systemd necesita saber dónde está su socket; nada más del daemon debe acabar en
/// `/proc/1/environ` del sandbox.
fn clean_env(command: &mut Command) {
    command.env_clear();
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        command.env("XDG_RUNTIME_DIR", dir);
    }
}

/// Un proceso en marcha en su sandbox. Al soltarlo muere todo el árbol.
pub struct Running {
    // El orden importa: el proceso debe morir antes de que `guard` detenga la unidad.
    pub child: Child,
    guard: Guard,
    /// Lo que cuenta `bwrap` en su `--json-status-fd`. El agente no lo ve.
    status: PathBuf,
    _files: Vec<NamedTempFile>,
}

impl Running {
    /// Espera a que termine y devuelve su código de salida según `bwrap`. `None` si lo
    /// mataron desde fuera, por ejemplo por superar la memoria; si el programa no llegó a
    /// ejecutarse, es un error.
    pub async fn wait(&mut self) -> Result<Option<i32>> {
        self.child.wait().await?;
        let (mut code, mut started, mut bwrap) = (None, false, None);
        for line in std::fs::read(&self.status)?.split(|b| *b == b'\n') {
            let Ok(event) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
            code = code.or(event["exit-code"].as_i64().and_then(|c| c.try_into().ok()));
            started |= event["child-pid"].is_u64();
            bwrap = bwrap.or(event["bwrap"].as_i64());
        }
        // Si `bwrap` acabó por sí mismo sin decir el código es que no llegó a ejecutar nada.
        let killed = started && bwrap.is_none_or(|c| c > 128);
        ensure!(code.is_some() || killed, "no se pudo arrancar el sandbox");
        Ok(code)
    }

    /// Mata lo que quede y no vuelve hasta que no hay ningún proceso.
    pub async fn finish(mut self) -> Result<()> {
        // Primero el proceso inicial, para que no pueda crear la unidad después de detenerla.
        // `start_kill` falla si ya había terminado.
        let _ = self.child.start_kill();
        self.child.wait().await.context("no se pudo detener el proceso")?;
        self.guard.finish().await
    }
}

/// Mantiene viva la unidad. Al soltarlo, por cualquier motivo, un hilo mata todo el árbol.
struct Guard {
    stop: mpsc::Sender<()>,
    done: oneshot::Receiver<Result<()>>,
}

impl Guard {
    /// Detiene la unidad y espera hasta que no queda ningún proceso.
    async fn finish(self) -> Result<()> {
        drop(self.stop);
        self.done.await.context("el hilo del sandbox terminó de forma inesperada")?
    }
}

/// Lanza la orden desde un hilo propio que vive tanto como ella, porque la señal de
/// muerte del padre salta cuando termina el hilo que lanza, no el proceso.
///
/// Solo recibe los descriptores 0-2.
async fn spawn(command: Command, unit: String) -> Result<(Child, Guard)> {
    let handle = Handle::current();
    let (child_tx, child_rx) = oneshot::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let (done_tx, done) = oneshot::channel();
    thread::Builder::new().name("stardust-sandbox".into()).spawn(move || {
        let runtime = handle.enter();
        // De uno en uno: marcar los descriptores afecta a todo el proceso.
        static SPAWNING: Mutex<()> = Mutex::new(());
        let lock = SPAWNING.lock();
        // El daemon puede haber heredado descriptores abiertos de quien lo lanzó.
        close_fds::set_fds_cloexec(3, &[]);
        let child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .context("no se pudo arrancar el sandbox");
        drop(lock);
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

/// Niega el llavero del kernel, que no entiende de namespaces, y llamadas con mucha superficie de
/// ataque que ninguna herramienta de desarrollo necesita. El filtro mata a los programas de otra
/// arquitectura (32 bits), cuyos números de llamada son distintos.
fn syscall_filter() -> Result<Vec<u8>> {
    /// La ABI x32 usa los mismos números con este bit y la misma arquitectura.
    const X32: i64 = 0x4000_0000;
    let denied = [
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
    ];
    let rules = denied.into_iter().flat_map(|n| [(n, vec![]), (n | X32, vec![])]).collect();
    let deny = SeccompAction::Errno(libc::EPERM as u32);
    let arch = std::env::consts::ARCH.try_into()?;
    let program: BpfProgram =
        SeccompFilter::new(rules, SeccompAction::Allow, deny, arch)?.try_into()?;
    // `struct sock_filter`, tal como lo lee `bwrap`.
    let bytes = |op: &seccompiler::sock_filter| {
        let ([a, b], [c, d, e, f]) = (op.code.to_ne_bytes(), op.k.to_ne_bytes());
        [a, b, op.jt, op.jf, c, d, e, f]
    };
    Ok(program.iter().flat_map(bytes).collect())
}

/// Quien llama ya ha matado el proceso inicial, así que la unidad no puede aparecer después.
fn stop_unit(unit: &str) -> Result<()> {
    let systemctl = |args: &[&str]| {
        let mut command = Command::new("/usr/bin/systemctl");
        clean_env(&mut command);
        command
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

#[test]
fn own_public_addresses_are_found() {
    let table = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n\
        Local:\n     |-- 127.0.0.1\n        /32 host LOCAL\n     |-- 100.71.1.1\n        \
        /32 host LOCAL\n     |-- 203.0.113.5\n        /32 host LOCAL\n     |-- 203.0.113.9\n        \
        /32 link BROADCAST\n";
    assert_eq!(parse_local(table), ["203.0.113.5"]);
}
