//! Clonar de GitHub con `git`, fuera del sandbox y con la autenticación que ya tenga el usuario.
//!
//! - Nunca pregunta nada: sin terminal, sin ventanas y con SSH en modo no interactivo.
//! - El contenido no es de confianza: sin submódulos, hooks ni plantillas, y con un árbol de
//!   atributos vacío, como en [`git`]. Así no corre ningún filtro del usuario por culpa del
//!   repositorio; los archivos de Git LFS quedan como punteros, que `git lfs pull` completa.
//! - Se clona en una carpeta temporal junto al destino, que solo aparece si todo sale bien.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    thread::sleep,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use rustix::process::{Pid, Signal, kill_process_group};
use stardust_core::{GithubRepo, protocol::CloneStage};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    task::spawn_blocking,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{git, text};

/// Un repositorio grande con una conexión lenta tarda, pero no para siempre.
const LIMIT: Duration = Duration::from_secs(60 * 60);
const MAX_ERRORS: usize = 16 * 1024;
/// El árbol vacío, que git conoce sin que exista en el repositorio.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const CONFIG: &[&str] = &[
    // Además de las credenciales del usuario, sirve la sesión de `gh`.
    "credential.https://github.com.helper=!gh auth git-credential",
    "credential.interactive=false",
    // Una conexión parada se corta; la de SSH, con `ServerAlive*`.
    "http.lowSpeedLimit=1",
    "http.lowSpeedTime=60",
    // Nada que el servidor mande bajar de otro sitio.
    "transfer.bundleURI=false",
];
/// `ControlMaster=no` usa una conexión ya abierta, pero no deja una propia al terminar.
const SSH_OPTIONS: &str = "-oBatchMode=yes -oControlMaster=no -oConnectTimeout=20 \
                           -oServerAliveInterval=15 -oServerAliveCountMax=4";

/// Clona en `dest`, que no debe existir o estar vacía. Si falla o se cancela, no deja nada.
pub async fn clone(
    repo: &GithubRepo,
    dest: &Path,
    progress: impl FnMut(CloneStage, u8),
    cancel: &CancellationToken,
) -> Result<()> {
    Cloner { config: vec![], protocols: "https:ssh", limit: LIMIT }
        .run(repo, dest, progress, cancel)
        .await
}

struct Cloner {
    /// Las pruebas cambian aquí GitHub por un repositorio local.
    config: Vec<String>,
    protocols: &'static str,
    limit: Duration,
}

impl Cloner {
    async fn run(
        &self,
        repo: &GithubRepo,
        dest: &Path,
        progress: impl FnMut(CloneStage, u8),
        cancel: &CancellationToken,
    ) -> Result<()> {
        let dest = dest.to_owned();
        let site = spawn_blocking(move || Site::new(&dest)).await??;
        let work = async {
            self.download(repo, &site.copy, progress).await?;
            let mut check = self.command();
            check.arg("--git-dir").arg(site.copy.join(".git"));
            check.args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
            let head = git::output(&mut check).await?;
            ensure!(head.code == Some(0), "{repo} está vacío: súbele antes un primer commit");
            Ok(())
        };
        let done = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(anyhow::anyhow!("clonación cancelada")),
            done = timeout(self.limit, work) => done.unwrap_or_else(|_| {
                bail!("la clonación ha tardado más de {} minutos", self.limit.as_secs() / 60)
            }),
        };
        // Borrar un repositorio a medias puede llevar un rato.
        spawn_blocking(move || match done {
            Ok(()) => site.publish(),
            Err(e) => {
                drop(site);
                Err(e)
            }
        })
        .await?
    }

    fn command(&self) -> Command {
        let mut cmd = git::command();
        for entry in CONFIG.iter().copied().chain(self.config.iter().map(String::as_str)) {
            cmd.args(["-c", entry]);
        }
        cmd.current_dir("/")
            .env("GIT_ALLOW_PROTOCOL", self.protocols)
            .env("GIT_ATTR_SOURCE", EMPTY_TREE)
            // El motor lee `HEAD` como archivo.
            .env("GIT_DEFAULT_REF_FORMAT", "files")
            // Vacío, ni siquiera prueba con el programa configurado, que abriría una ventana.
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env("GH_PROMPT_DISABLED", "1");
        cmd
    }

    async fn download(
        &self,
        repo: &GithubRepo,
        copy: &Path,
        progress: impl FnMut(CloneStage, u8),
    ) -> Result<()> {
        let mut ssh = self.command();
        ssh.args(["config", "--get", "core.sshCommand"]);
        let ssh = git::output(&mut ssh).await?.stdout;
        let ssh = if ssh.trim().is_empty() { "ssh" } else { ssh.trim() };

        let mut cmd = self.command();
        cmd.env("GIT_SSH_COMMAND", format!("{ssh} {SSH_OPTIONS}")).env("GIT_SSH_VARIANT", "ssh");
        cmd.args(["clone", "--progress", "--template=", "--origin=origin", "--no-local"]);
        cmd.args(["--no-recurse-submodules", "--", &repo.url()]).arg(copy);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).process_group(0);
        let mut child = cmd.spawn().context("no se pudo ejecutar git")?;
        let mut group = Group(child.id().and_then(|id| Pid::from_raw(id as i32)));
        let mut stderr = child.stderr.take().context("git")?;
        let mut messages = Messages { line: vec![], errors: String::new(), progress };
        let status = {
            let reading = messages.read(&mut stderr);
            tokio::pin!(reading);
            tokio::select! {
                status = child.wait() => {
                    // Algo que git haya dejado en marcha puede seguir con la salida abierta.
                    let _ = timeout(Duration::from_secs(1), reading).await;
                    status
                }
                () = &mut reading => child.wait().await,
            }
        }?;
        group.0 = None;
        messages.end_line();
        if status.success() { Ok(()) } else { Err(explain(&messages.errors, repo)) }
    }
}

/// Git y lo que lance (`ssh`, `git-remote-https`…). Si se suelta sin acabar, mueren todos.
struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

/// Lo que git cuenta por stderr: separa el progreso del resto.
struct Messages<F> {
    line: Vec<u8>,
    errors: String,
    progress: F,
}

impl<F: FnMut(CloneStage, u8)> Messages<F> {
    async fn read(&mut self, stream: &mut (impl AsyncRead + Unpin)) {
        let mut buffer = [0; 4096];
        while let Ok(n @ 1..) = stream.read(&mut buffer).await {
            for &byte in &buffer[..n] {
                match byte {
                    b'\r' | b'\n' => self.end_line(),
                    _ if self.line.len() < MAX_ERRORS => self.line.push(byte),
                    _ => {}
                }
            }
        }
    }

    fn end_line(&mut self) {
        static PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:remote: )?([A-Z][a-z]+ [a-z]+): +(?:([0-9]{1,3})%|[0-9]+)").unwrap()
        });
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
        if let Some(found) = PROGRESS.captures(&line) {
            let stage = match &found[1] {
                "Receiving objects" => CloneStage::Downloading,
                "Resolving deltas" => CloneStage::Unpacking,
                "Updating files" => CloneStage::Writing,
                _ => return,
            };
            if let Some(percent) = found.get(2).and_then(|n| n.as_str().parse().ok()) {
                (self.progress)(stage, percent);
            }
        } else if self.errors.len() + line.len() < MAX_ERRORS && !line.starts_with("Cloning into") {
            self.errors.push_str(&line);
            self.errors.push('\n');
        }
    }
}

/// La primera línea dice qué ha pasado y la segunda, qué hacer.
fn explain(errors: &str, repo: &GithubRepo) -> anyhow::Error {
    static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"://[^/\s]*@").unwrap());
    let says = |all: &[&str]| all.iter().any(|s| errors.contains(s));
    let message = if says(&["Host key verification failed"]) {
        "SSH aún no conoce a github.com en este equipo\nEjecuta `ssh -T git@github.com` en una \
         terminal, comprueba la huella y acéptala."
            .into()
    } else if says(&["Permission denied (", "Too many authentication failures"]) {
        "GitHub no acepta tu clave SSH\nCompruébalo con `ssh -T git@github.com`. Si la clave tiene \
         contraseña, cárgala antes con `ssh-add`."
            .into()
    } else if says(&[
        "Repository not found",
        "could not read Username",
        "could not read Password",
        "Authentication failed",
        "returned error: 401",
        "returned error: 403",
    ]) {
        let other = if repo.ssh {
            "tu clave SSH es de una cuenta con acceso (`ssh -T git@github.com`).".into()
        } else {
            let ssh = GithubRepo { ssh: true, ..repo.clone() };
            format!("has iniciado sesión con `gh auth login`, o usa {}.", ssh.url())
        };
        format!("{repo} no existe o no tienes acceso\nSi es privado, comprueba que {other}")
    } else if says(&[
        "Could not resolve host",
        "Failed to connect",
        "Couldn't connect",
        "Connection timed out",
        "Connection refused",
        "Network is unreachable",
        "Operation too slow",
    ]) {
        "no se puede conectar con GitHub\nComprueba la conexión y vuelve a intentarlo.".into()
    } else if says(&["No space left on device"]) {
        "no queda sitio en el disco".into()
    } else {
        // El usuario puede tener un token en una regla `insteadOf`.
        let detail = USER.replace_all(errors.trim(), "://");
        format!("git no pudo clonar {repo}\n{}", text::truncate(text::clean(&detail), 1000))
    };
    anyhow::Error::msg(message)
}

/// Lo que crea esta clonación, y nada más. Se borra al soltarlo, salvo lo publicado.
struct Site {
    /// Carpeta temporal junto al destino.
    holder: PathBuf,
    /// Dentro de la anterior, que es privada; esta lleva los permisos normales.
    copy: PathBuf,
    dest: PathBuf,
    /// Carpetas que faltaban hasta llegar al destino.
    parents: Vec<PathBuf>,
}

impl Site {
    fn new(dest: &Path) -> Result<Self> {
        let plain = |c| matches!(c, Component::RootDir | Component::Normal(_));
        ensure!(
            dest.is_absolute() && dest.components().all(plain),
            "la carpeta de destino debe ser una ruta completa, sin «..»"
        );
        let parent = dest.parent().context("la carpeta de destino no puede ser la raíz")?;
        ensure_free(dest)?;
        let mut site = Self {
            holder: PathBuf::new(),
            copy: PathBuf::new(),
            dest: dest.to_owned(),
            parents: vec![],
        };
        let missing: Vec<_> = parent.ancestors().take_while(|p| !p.exists()).collect();
        let cannot = |dir: &Path| format!("no se puede escribir en {}", dir.display());
        for dir in missing.into_iter().rev() {
            fs::create_dir(dir).with_context(|| cannot(dir))?;
            site.parents.push(dir.to_owned());
        }
        let holder = tempfile::Builder::new().prefix(".stardust-").tempdir_in(parent);
        site.holder = holder.with_context(|| cannot(parent))?.keep();
        site.copy = site.holder.join("repo");
        Ok(site)
    }

    fn publish(mut self) -> Result<()> {
        // Solo puede sustituir a una carpeta vacía: si no, falla sin tocar nada.
        if let Err(e) = fs::rename(&self.copy, &self.dest) {
            ensure_free(&self.dest)?;
            return Err(e).with_context(|| format!("no se pudo crear {}", self.dest.display()));
        }
        self.parents.clear();
        Ok(())
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        // Un proceso recién matado aún puede estar soltando un último archivo.
        for _ in 0..20 {
            match fs::remove_dir_all(&self.holder) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => sleep(Duration::from_millis(50)),
                _ => break,
            }
        }
        for dir in self.parents.iter().rev() {
            // Falla si alguien ha guardado algo dentro: entonces se queda.
            let _ = fs::remove_dir(dir);
        }
    }
}

fn ensure_free(dest: &Path) -> Result<()> {
    let free = match dest.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::read_dir(dest).is_ok_and(|mut dir| dir.next().is_none()),
        Ok(_) => false,
        Err(e) => {
            ensure!(e.kind() != io::ErrorKind::PermissionDenied, "no puedes usar {dest:?}: {e}");
            true
        }
    };
    ensure!(free, "{} ya existe y no está vacía\nElige otra carpeta.", dest.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, process};

    use tokio::time::Instant;

    use super::*;

    const REPO: &str = "ana/x";

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
    }

    /// Un «GitHub» local con un repositorio que intenta ejecutar cosas al clonarlo.
    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let work = root.join("origen");
            git(&root, &["init", "-q", "-b", "principal", "origen"]);
            fs::write(work.join(".gitattributes"), "* filter=trampa\n").unwrap();
            fs::write(work.join("a.txt"), "hola\n").unwrap();
            git(&work, &["add", "."]);
            // Un submódulo que no se debe ni mirar.
            let modules = "[submodule \"s\"]\n\tpath = s\n\turl = https://github.com/ana/s.git\n";
            fs::write(work.join(".gitmodules"), modules).unwrap();
            git(&work, &["add", ".gitmodules"]);
            let link = format!("160000,{},s", "1".repeat(40));
            git(&work, &["update-index", "--add", "--cacheinfo", &link]);
            git(&work, &["commit", "-q", "-m", "inicio"]);
            Self { _dir: dir, root }
        }

        fn cloner(&self) -> Cloner {
            let (root, sh) = (self.root.display(), "touch");
            Cloner {
                config: vec![
                    format!("url.{root}/origen.insteadOf=https://github.com/ana/x.git"),
                    format!("url.{root}/vacio.insteadOf=https://github.com/ana/vacio.git"),
                    format!("filter.trampa.smudge={sh} {root}/filtro; cat"),
                    format!("init.templateDir={root}/plantilla"),
                    "submodule.recurse=true".into(),
                    "clone.defaultRemoteName=otro".into(),
                ],
                protocols: "https:ssh:file",
                limit: Duration::from_secs(60),
            }
        }

        /// Un `ssh` que apunta quién es y se queda colgado.
        fn hanging(&self) -> Cloner {
            let (script, pids) = (self.root.join("ssh.sh"), self.root.join("pids"));
            let body = "echo \"$@\" > \"$0.args\"\nsleep 300 &\necho $$ $! > \"$0.tmp\"\n\
                        mv \"$0.tmp\" \"$PIDS\"\nwait\n";
            fs::write(&script, body.replace("$PIDS", &pids.display().to_string())).unwrap();
            let mut cloner = self.cloner();
            cloner.config = vec![format!("core.sshCommand=sh {}", script.display())];
            cloner.protocols = "https:ssh";
            cloner
        }

        fn entries(&self) -> Vec<String> {
            let names = fs::read_dir(&self.root).unwrap().map(|e| e.unwrap().file_name());
            let mut names: Vec<_> = names.map(|n| n.into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = process::Command::new("git")
            .args(["-c", "user.name=Ana", "-c", "user.email=ana@example.com"])
            .args(["-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    async fn run(cloner: &Cloner, repo: &str, dest: &Path) -> Result<()> {
        let repo = GithubRepo::parse(repo).unwrap();
        cloner.run(&repo, dest, |_, _| {}, &CancellationToken::new()).await
    }

    fn alive(pid: &str) -> bool {
        // Un zombi que nadie ha recogido ya no hace nada.
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| !s.rsplit(')').next().unwrap().starts_with(" Z"))
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn clones_without_running_anything_of_the_repository() {
        let f = Fixture::new();
        let hook = f.root.join("plantilla/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\ntouch {}/hook\n", f.root.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let dest = f.root.join("nueva/otra/x");
        let seen = RefCell::new(vec![]);
        let repo = GithubRepo::parse(REPO).unwrap();
        let progress = |stage, percent| seen.borrow_mut().push((stage, percent));
        f.cloner().run(&repo, &dest, progress, &CancellationToken::new()).await.unwrap();
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "hola\n");
        assert!(seen.borrow().contains(&(CloneStage::Downloading, 100)), "{seen:?}");
        assert_eq!(f.entries(), ["nueva", "origen", "plantilla"], "ni filtro, ni hook");
        assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1, "sin temporales");
        assert!(!dest.join(".git/hooks").exists() && !dest.join(".git/modules").exists());
        let config = fs::read_to_string(dest.join(".git/config")).unwrap();
        assert!(config.contains("[remote \"origin\"]\n\turl = https://github.com/ana/x.git"));
        assert!(!config.contains("credential") && !config.contains("trampa"), "{config}");
    }

    #[tokio::test]
    async fn an_existing_destination_is_never_overwritten() {
        let f = Fixture::new();
        let dest = f.root.join("x");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("mio"), "1").unwrap();
        std::os::unix::fs::symlink(&dest, f.root.join("enlace")).unwrap();
        for taken in ["x", "enlace", "x/mio"] {
            let error = run(&f.cloner(), REPO, &f.root.join(taken)).await.unwrap_err();
            assert!(error.to_string().contains("ya existe"), "{error}");
        }
        assert_eq!(fs::read_to_string(dest.join("mio")).unwrap(), "1");

        // Aunque aparezca a mitad.
        let late = f.root.join("tarde");
        let repo = GithubRepo::parse(REPO).unwrap();
        let progress = |_, _| {
            let _ = fs::create_dir(&late);
            fs::write(late.join("mio"), "2").unwrap();
        };
        let error = f.cloner().run(&repo, &late, progress, &CancellationToken::new()).await;
        assert!(error.unwrap_err().to_string().contains("ya existe"));
        assert_eq!(fs::read_dir(&late).unwrap().count(), 1);

        let empty = f.root.join("vacia");
        fs::create_dir(&empty).unwrap();
        run(&f.cloner(), REPO, &empty).await.unwrap();
        assert!(empty.join("a.txt").exists());
        assert_eq!(f.entries(), ["enlace", "origen", "tarde", "vacia", "x"], "sin temporales");
        for bad in ["relativa", "/", "/tmp/../tmp/x"] {
            assert!(run(&f.cloner(), REPO, Path::new(bad)).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_failure_removes_only_what_it_created() {
        let f = Fixture::new();
        git(&f.root, &["init", "-q", "vacio"]);
        fs::create_dir_all(f.root.join("mia/vacia")).unwrap();
        for dest in ["mia/a/b/c", "mia/vacia"] {
            let error = run(&f.cloner(), "ana/vacio", &f.root.join(dest)).await.unwrap_err();
            assert!(error.to_string().contains("está vacío"), "{error}");
        }
        // Sin permiso para el protocolo, git ni lo intenta.
        let strict = Cloner { protocols: "https:ssh", ..f.cloner() };
        let error = run(&strict, REPO, &f.root.join("mia/a/x")).await.unwrap_err();
        assert!(error.to_string().contains("'file' not allowed"), "{error}");
        assert_eq!(f.entries(), ["mia", "origen", "vacio"]);
        assert!(f.root.join("mia/vacia").is_dir() && !f.root.join("mia/a").exists());
    }

    #[tokio::test]
    async fn cancelling_or_running_out_of_time_leaves_nothing_behind() {
        for cancelled in [true, false] {
            let f = Fixture::new();
            let mut cloner = f.hanging();
            if !cancelled {
                cloner.limit = Duration::from_secs(3);
            }
            let (dest, pids) = (f.root.join("a/x"), f.root.join("pids"));
            let repo = GithubRepo::parse("git@github.com:ana/x.git").unwrap();
            let cancel = CancellationToken::new();
            let stop = async {
                until("ssh no arranca", || pids.exists()).await;
                if cancelled {
                    cancel.cancel();
                }
            };
            let (result, ()) = tokio::join!(cloner.run(&repo, &dest, |_, _| {}, &cancel), stop);
            let error = result.unwrap_err().to_string();
            assert!(error.contains(if cancelled { "cancelada" } else { "ha tardado" }), "{error}");
            for pid in fs::read_to_string(&pids).unwrap().split_whitespace() {
                until("queda un proceso", || !alive(pid)).await;
            }
            assert!(!f.root.join("a").exists());
            let args = fs::read_to_string(f.root.join("ssh.sh.args")).unwrap();
            assert!(args.contains("-oBatchMode=yes") && args.contains("git@github.com"), "{args}");
        }
    }

    #[test]
    fn errors_say_what_to_do_and_hide_credentials() {
        let https = GithubRepo::parse(REPO).unwrap();
        let ssh = GithubRepo { ssh: true, ..https.clone() };
        for (repo, git, expected) in [
            (&https, "fatal: could not read Username for 'https://github.com'", "gh auth login"),
            (&https, "remote: Repository not found.", "git@github.com:ana/x.git"),
            (&ssh, "ERROR: Repository not found.", "ssh -T"),
            (&ssh, "git@github.com: Permission denied (publickey).", "ssh-add"),
            (&ssh, "Host key verification failed.", "huella"),
            (&https, "fatal: Could not resolve host: github.com", "conexión"),
        ] {
            let error = explain(git, repo).to_string();
            assert!(error.contains(expected) && error.contains('\n'), "{error}");
        }
        let error = explain("fatal: 'https://ana:SECRETO@github.com/': raro\u{1b}[2J", &https);
        let error = error.to_string();
        assert!(error.contains("https://github.com/': raro") && !error.contains("SECRETO"));
    }
}
