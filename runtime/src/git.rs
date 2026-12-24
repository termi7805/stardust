//! Worktrees y fusiones con el binario `git`. Ver `docs/security.md`.
//!
//! El contenido de los commits y del worktree no es de confianza, y git puede ejecutar programas
//! por su culpa. Por eso:
//! - Siempre se pasa el `--git-dir` real, nunca el que diga el archivo `.git` del worktree.
//! - Sin hooks, fsmonitor, firma, textconv ni diff externo.
//! - `GIT_ATTR_SOURCE` apunta a un árbol vacío: se ignoran todos los `.gitattributes`. Así el
//!   agente no puede activar filtros ni drivers de merge definidos por el usuario (tampoco LFS:
//!   sus archivos se tratan como punteros), ocultar un archivo del diff con `-diff` ni evitar
//!   un conflicto con `merge=union`. Sigue vigente `.git/info/attributes`, que es del usuario.
//! - Todo git que lee el worktree de un agente corre en el sandbox ([`Repo::contained`]); fuera
//!   solo se opera con commits.

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::{DiffStat, protocol::Branch};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

use crate::{
    sandbox::{Quota, Running, Sandbox, Tools},
    text,
};

const CONFIG: &[&str] = &[
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.attributesFile=/dev/null",
    "commit.gpgSign=false",
    "submodule.recurse=false",
    "worktree.useRelativePaths=false",
    // Sin procesos de mantenimiento en segundo plano.
    "gc.auto=0",
    "maintenance.auto=false",
    // Los archivos grandes se tratan como binarios, sin cargarlos en memoria.
    "core.bigFileThreshold=10m",
];

/// Ningún git debe tardar tanto; protege de contenido pensado para colgarlo.
const TIMEOUT: Duration = Duration::from_secs(300);
const MAX_OUTPUT: u64 = 64 << 20;

/// Límites de git cuando lee el worktree de un agente.
const QUOTA: Quota = Quota { memory_mb: 1024, max_tasks: 64, timeout_secs: 120 };

/// Tamaño aparente de lo nuevo o cambiado: por archivo y en total. Un archivo disperso apenas
/// ocupa disco, pero lo ocuparía al extraerlo.
const MAX_FILE: u64 = 100 << 20;
const MAX_TOTAL: u64 = 300 << 20;

/// Corre dentro del sandbox: índice y objetos nuevos van a memoria y salen como un pack por
/// stdout, precedidos por el árbol. El repositorio está en solo lectura.
const COMMIT_SCRIPT: &str = r#"
set -eu
cp -- "$GIT_DIR/index" /tmp/index
mkdir -p /tmp/objects/info
echo /base-objects > /tmp/objects/info/alternates
export GIT_INDEX_FILE=/tmp/index GIT_OBJECT_DIRECTORY=/tmp/objects
git ls-files -z --others --modified --exclude-standard > /tmp/files
# Los borrados no tienen tamaño y hacen fallar a stat.
xargs -0 -r stat -c %s -- < /tmp/files > /tmp/sizes 2> /dev/null || :
awk -v file="$MAX_FILE" -v total="$MAX_TOTAL" \
    '$1 > file { exit 1 } { sum += $1 } sum > total { exit 1 }' /tmp/sizes || exit 90
git add --all -- .
tree=$(git write-tree)
echo "$tree"
git rev-list --objects --no-object-names "$tree" --not "$BASE" > /tmp/list
git pack-objects --quiet --stdout --window=0 < /tmp/list
"#;

/// De las rutas recibidas, escribe las que ignora el commit de partida. Solo mira sus
/// `.gitignore`, no los que haya dejado el agente.
const IGNORED_SCRIPT: &str = r#"
set -eu
mkdir /tmp/rules
export GIT_INDEX_FILE=/tmp/index GIT_WORK_TREE=/tmp/rules
cd /tmp/rules
git read-tree "$BASE"
git ls-files -z -- ':(glob)**/.gitignore' | git checkout-index -z --stdin
git check-ignore -z --no-index --stdin < /run/stardust/entrada || [ $? = 1 ]
"#;

/// También dentro del sandbox, con el worktree escribible. Lo que pueda esconder algo a la fase
/// siguiente o a quien revisa se borra aunque esté ignorado; `read-tree` repone lo que esté en el
/// commit:
/// - todos los `.gitignore`, para que solo cuenten los del commit de destino;
/// - lo que los agentes leen como instrucciones o configuración, salvo entre las dependencias.
const REUSE_SCRIPT: &str = r#"
set -eu
cp -- "$GIT_DIR/index" /tmp/index
export GIT_INDEX_FILE=/tmp/index
find . -path ./.git -prune -o -name .gitignore ! -type d -exec rm -f -- {} +
find . -path ./.git -prune \
    -o -type d \( -name node_modules -o -name .venv -o -name venv -o -name vendor \) -prune \
    -o \( -iname claude.md -o -iname claude.local.md -o -iname agents.md \
        -o -iname agents.override.md -o -iname agent.md -o -iname gemini.md -o -iname context.md \
        -o -iname .claude -o -iname .codex -o -iname .opencode -o -iname 'opencode.json*' \
        -o -iname .gemini -o -iname .agents -o -iname .agent -o -iname .antigravity \
        -o -iname .mcp.json -o -iname .cursor -o -iname .cursorrules \) \
    -prune -exec rm -rf -- {} +
git read-tree --reset -u "$BASE"
git clean -ffdq
"#;

/// Prefijo de las ramas de trabajo de Stardust.
pub const OWN: &str = "stardust/";
const MAX_BRANCHES: usize = 300;

#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    /// Directorio git compartido por todos los worktrees.
    common: PathBuf,
    /// Directorio git propio de `root`; coincide con `common` salvo en un worktree enlazado.
    git_dir: PathBuf,
    base_branch: String,
    empty_tree: String,
}

/// Worktree de un nodo. `base` es el commit de partida, ya con los predecesores fusionados.
#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    pub commit: String,
    pub diff: DiffStat,
}

pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(self, action: &str) -> Result<String> {
        if self.code == Some(0) {
            return Ok(self.stdout.trim_end_matches('\n').to_owned());
        }
        bail!("git no pudo {action}: {}", text::truncate(text::clean(self.stderr.trim()), 2000))
    }
}

pub(crate) fn command() -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .kill_on_drop(true)
        .arg("--no-pager");
    for entry in CONFIG {
        cmd.args(["-c", entry]);
    }
    cmd
}

pub(crate) async fn output(cmd: &mut Command) -> Result<Output> {
    feed(cmd, &[]).await
}

/// Ejecuta git (o `gh`) con esta entrada, con tiempo y salida acotados. Al soltar el futuro, git muere.
pub(crate) async fn feed(cmd: &mut Command, input: &[u8]) -> Result<Output> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("no se pudo ejecutar git")?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut stdin, stdout, stderr) =
        (stdin.context("git")?, stdout.context("git")?, stderr.context("git")?);
    let work = async {
        let send = async {
            // Si git no lee su entrada, el motivo estará en su salida.
            let _ = stdin.write_all(input).await;
            drop(stdin);
        };
        let ((), stdout, stderr) =
            tokio::join!(send, read_capped(stdout, MAX_OUTPUT), read_capped(stderr, 1 << 20));
        anyhow::Ok(Output {
            stdout: String::from_utf8_lossy(&stdout?).into_owned(),
            stderr: String::from_utf8_lossy(&stderr?).into_owned(),
            code: child.wait().await?.code(),
        })
    };
    timeout(TIMEOUT, work).await.context("git tardó demasiado")?
}

async fn read_capped(stream: impl AsyncRead + Unpin, max: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    stream.take(max + 1).read_to_end(&mut bytes).await?;
    ensure!(bytes.len() as u64 <= max, "la salida de git es demasiado grande");
    Ok(bytes)
}

/// Busca lo que git no debe ni mirar: repositorios anidados, en los que ejecutaría lo que diga su
/// configuración, y tuberías o dispositivos, que lo colgarían. Trabaja con bytes y sin seguir
/// enlaces. Devuelve rutas relativas a `root`.
fn special_files(root: &Path) -> Result<Vec<PathBuf>> {
    let (mut pending, mut found) = (vec![root.to_owned()], vec![]);
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .with_context(|| format!("no se puede leer {:?}", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let (path, kind) = (entry.path(), entry.file_type()?);
            let special = if entry.file_name().as_bytes().eq_ignore_ascii_case(b".git") {
                !(dir == root && entry.file_name() == ".git" && kind.is_file())
            } else if kind.is_dir() {
                pending.push(path.clone());
                false
            } else {
                !(kind.is_file() || kind.is_symlink())
            };
            if special {
                ensure!(found.len() < 10_000, "hay demasiados repositorios anidados o tuberías");
                found.push(path.strip_prefix(root)?.to_owned());
            }
        }
    }
    Ok(found)
}

/// Un solo commit con el árbol exacto de `commit` y `base` como único padre. Así no se publica lo
/// que un nodo guardó y otro borró, que no sale en el diff que aprobó la persona. Con los mismos
/// datos da siempre el mismo commit.
pub(crate) async fn squash(common: &Path, commit: &str, base: &str) -> Result<String> {
    let git = async |args: &[&str]| {
        let mut cmd = command();
        cmd.args(["-c", "i18n.logOutputEncoding=UTF-8"]).arg("--git-dir").arg(common).args(args);
        output(&mut cmd).await?.ok("leer el commit aprobado")
    };
    let show = async |format: &str| {
        git(&["show", "-s", "--date=raw", &format!("--format={format}"), commit]).await
    };
    if commit == base || show("%P").await? == base {
        return Ok(commit.into());
    }
    let tree = show("%T").await?;
    let mut cmd = command();
    cmd.args(["-c", "i18n.commitEncoding=UTF-8"]).arg("--git-dir").arg(common);
    cmd.args(["commit-tree", "--no-gpg-sign", "-F", "-", "-p", base, &tree]);
    for (who, key) in [("AUTHOR", "a"), ("COMMITTER", "c")] {
        cmd.env(format!("GIT_{who}_NAME"), show(&format!("%{key}n")).await?);
        cmd.env(format!("GIT_{who}_EMAIL"), show(&format!("%{key}e")).await?);
        cmd.env(format!("GIT_{who}_DATE"), format!("@{}", show(&format!("%{key}d")).await?));
    }
    let message = show("%B").await?;
    let squashed = feed(&mut cmd, message.as_bytes()).await?.ok("compactar los commits")?;
    let check = git(&["show", "-s", "--format=%T %P", &squashed]).await?;
    ensure!(check == format!("{tree} {base}"), "el commit compactado no coincide con el aprobado");
    Ok(squashed)
}

/// Rutas absolutas de `--git-common-dir`, `--git-dir` y la raíz del checkout (o la propia ruta en
/// un repositorio sin checkout).
async fn locate(root: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let root = root
        .canonicalize()
        .with_context(|| format!("no se puede abrir el repositorio {}", root.display()))?;
    let rev_parse = async |args: &[&str]| {
        let mut cmd = command();
        cmd.arg("-C").arg(&root).args(["rev-parse", "--path-format=absolute"]).args(args);
        output(&mut cmd).await
    };
    let dir = async |arg| -> Result<PathBuf> {
        let path = rev_parse(&[arg]).await?.ok("abrir el repositorio")?;
        Ok(PathBuf::from(path).canonicalize()?)
    };
    let (common, git_dir) = (dir("--git-common-dir").await?, dir("--git-dir").await?);
    let top = match rev_parse(&["--show-toplevel"]).await?.ok("") {
        Ok(top) => PathBuf::from(top).canonicalize()?,
        Err(_) => root,
    };
    Ok((common, git_dir, top))
}

/// Directorio git compartido del repositorio que contiene `root`.
pub(crate) async fn common_dir(root: &Path) -> Result<PathBuf> {
    Ok(locate(root).await?.0)
}

/// Versión de un fichero de configuración sin nada del usuario (remotos, credenciales, includes…):
/// solo lo que git necesita para entender el repositorio, y solo valores que no pueden ser una URL.
pub(crate) async fn safe_config(file: &Path) -> Result<String> {
    let mut cmd = command();
    cmd.current_dir("/").args(["config", "--no-includes", "--null", "--list", "--file"]).arg(file);
    let mut safe = String::new();
    for entry in output(&mut cmd).await?.ok("leer la configuración")?.split('\0') {
        // Una clave sin valor equivale a `true`.
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let Some((section, name)) = key.split_once('.') else { continue };
        let known = match section {
            "core" => ["repositoryformatversion", "bare", "filemode", "symlinks", "ignorecase"]
                .contains(&name),
            "extensions" => name.bytes().all(|b| b.is_ascii_alphanumeric()),
            _ => false,
        };
        let plain = value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        if known && plain {
            safe.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
        }
    }
    Ok(safe)
}

/// Directorio git de un worktree según el repositorio, sin leer nada del propio worktree.
pub(crate) fn git_dir_of(common: &Path, path: &Path) -> Result<Option<PathBuf>> {
    let Ok(entries) = std::fs::read_dir(common.join("worktrees")) else {
        return Ok(None);
    };
    let link = path.join(".git");
    for entry in entries {
        let dir = entry?.path();
        let Ok(target) = std::fs::read_to_string(dir.join("gitdir")) else { continue };
        let target = target.trim_end_matches('\n');
        if dir.join(target) == link {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// Mismo criterio conservador que `stardust-core`: impide opciones y revspecs.
pub(crate) fn check_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b));
    ensure!(valid, "rama o commit no válido: {name:?}");
    Ok(())
}

/// Ruta absoluta con el padre resuelto, sin seguir el último componente.
fn normalize(path: &Path) -> Result<PathBuf> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        bail!("ruta de worktree no válida: {}", path.display());
    };
    ensure!(path.is_absolute(), "la ruta del worktree debe ser absoluta: {}", path.display());
    std::fs::create_dir_all(parent)
        .with_context(|| format!("no se pudo crear {}", parent.display()))?;
    Ok(parent.canonicalize()?.join(name))
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

impl Repo {
    /// Comprueba que es un repositorio y que existe la rama base.
    pub async fn open(root: &Path, base_branch: &str) -> Result<Self> {
        let (common, git_dir, root) = locate(root).await?;
        let mut repo = Self {
            root,
            common,
            git_dir,
            base_branch: base_branch.into(),
            empty_tree: String::new(),
        };
        repo.empty_tree = repo.git(&["hash-object", "-t", "tree", "/dev/null"]).await?;
        ensure!(
            !repo.common.join("objects/info/alternates").exists(),
            "el repositorio toma objetos de otro (clone --shared o --reference): no se admite; \
             ejecuta `git repack -ad` y borra .git/objects/info/alternates"
        );
        repo.head_of(base_branch).await?;
        Ok(repo)
    }

    /// Las ramas locales de las que puede partir un trabajo y dónde está abierta cada una.
    pub async fn branches(root: &Path) -> Result<Vec<Branch>> {
        let (common, git_dir, root) = locate(root).await?;
        let (base_branch, empty_tree) = (String::new(), String::new());
        let repo = Self { root, common, git_dir, base_branch, empty_tree };
        let list = repo.git(&["worktree", "list", "--porcelain", "-z"]).await?;
        let mut places = HashMap::new();
        for (i, entry) in list.split("\0\0").enumerate() {
            let mut fields = entry.split('\0');
            let Some(path) = fields.next().and_then(|f| f.strip_prefix("worktree ")) else {
                continue;
            };
            let mut branch = None;
            let mut gone = false;
            for field in fields {
                branch = field.strip_prefix("branch refs/heads/").or(branch);
                gone |= field.starts_with("prunable");
            }
            // Para el principal, git deduce la ruta; la buena es la que se ha abierto.
            let main = i == 0 && repo.git_dir == repo.common;
            let path = if main { repo.root.clone() } else { path.into() };
            if let Some(branch) = branch.filter(|_| !gone) {
                places.insert(branch.to_owned(), path);
            }
        }
        let format = "--format=%(refname:strip=2)";
        let names =
            repo.git(&["for-each-ref", "--sort=-committerdate", format, "refs/heads"]).await?;
        let usable = names.lines().filter(|n| !n.starts_with(OWN) && check_name(n).is_ok());
        let branch = |name: &str| Branch { name: name.into(), worktree: places.remove(name) };
        Ok(usable.take(MAX_BRANCHES).map(branch).collect())
    }

    /// Lanza un script que lee el contenido del worktree, y por eso siempre en el sandbox: sin
    /// red, sin `$HOME` y con límites.
    async fn contained(
        &self,
        path: &Path,
        git_dir: &Path,
        base: &str,
        writable: bool,
        script: &str,
        input: &[u8],
    ) -> Result<Running> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let tools = Tools::detect()?;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("git-{}-{count}", std::process::id());
        let mut sandbox = Sandbox::new(&tools, &name, QUOTA)?;
        sandbox.worktree(&self.root, path, writable).await?;
        sandbox.file(input, Path::new("/run/stardust/entrada"))?;
        let objects = self.common.join("objects");
        sandbox.args([OsStr::new("--ro-bind"), objects.as_os_str(), OsStr::new("/base-objects")]);
        sandbox.env("GIT_DIR", git_dir);
        sandbox.env("GIT_WORK_TREE", path);
        sandbox.env("GIT_ATTR_SOURCE", &self.empty_tree);
        sandbox.env("BASE", base);
        sandbox.env("MAX_FILE", MAX_FILE.to_string());
        sandbox.env("MAX_TOTAL", MAX_TOTAL.to_string());
        let mut config: Vec<&str> =
            CONFIG.iter().copied().chain(["core.sparseCheckout=false"]).collect();
        // Al limpiar solo cuentan los `.gitignore` del commit, no lo que ignore el usuario por su
        // cuenta: eso no lo ve quien revisa.
        let exclude = self.common.join("info/exclude");
        if writable {
            config.push("core.excludesFile=/dev/null");
            if exclude.is_file() {
                sandbox.file(b"", &exclude)?;
            }
        } else if let Some(excludes) = self.user_excludes().await {
            sandbox.file(&excludes, Path::new("/run/stardust/excludes"))?;
            config.push("core.excludesFile=/run/stardust/excludes");
        }
        sandbox.env("GIT_CONFIG_COUNT", config.len().to_string());
        for (i, entry) in config.iter().enumerate() {
            let (key, value) = entry.split_once('=').context("configuración")?;
            sandbox.env(&format!("GIT_CONFIG_KEY_{i}"), key);
            sandbox.env(&format!("GIT_CONFIG_VALUE_{i}"), value);
        }
        let program = ["/bin/sh", "-c", script].map(OsString::from);
        sandbox.spawn(&program, Stdio::null(), Stdio::piped(), Stdio::piped()).await
    }

    async fn user_excludes(&self) -> Option<Vec<u8>> {
        let configured = self.git(&["config", "--type=path", "core.excludesFile"]).await.ok();
        let path = match configured {
            Some(path) => PathBuf::from(path),
            None => match std::env::var_os("XDG_CONFIG_HOME") {
                Some(dir) if !dir.is_empty() => PathBuf::from(dir),
                _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
            }
            .join("git/ignore"),
        };
        std::fs::read(path).ok()
    }

    /// Comprueba que la rama no existe o que la creó este mismo daemon y nadie la ha movido, y
    /// devuelve su commit. La prueba es una referencia propia, ligada a la carpeta de worktrees.
    async fn own_branch(&self, path: &Path, branch: &str) -> Result<Option<String>> {
        let read = async |name: &str| -> Result<Option<String>> {
            let out = self.try_git(&["rev-parse", "--verify", "--quiet", name]).await?;
            Ok((out.code == Some(0)).then(|| out.stdout.trim().to_owned()))
        };
        let Some(tip) = read(&format!("refs/heads/{branch}")).await? else { return Ok(None) };
        ensure!(
            read(&self.mark_of(path, branch).await?).await?.as_ref() == Some(&tip),
            "la rama {branch} ya existe y no es de este Stardust, o tiene commits ajenos: \
             renómbrala o bórrala"
        );
        Ok(Some(tip))
    }

    async fn mark_of(&self, path: &Path, branch: &str) -> Result<String> {
        let owner = path.parent().context("ruta de worktree no válida")?;
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["hash-object", "--stdin"]);
        let hash = feed(&mut cmd, owner.as_os_str().as_bytes()).await?.ok("calcular un hash")?;
        Ok(format!("refs/stardust/{hash}/{branch}"))
    }

    /// Mueve a la vez la rama y su marca de propiedad. Un valor `None` significa que no existe.
    async fn set_branch(
        &self,
        path: &Path,
        branch: &str,
        new: Option<&str>,
        old: Option<&str>,
    ) -> Result<()> {
        let zero = "0".repeat(self.empty_tree.len());
        let mark = self.mark_of(path, branch).await?;
        let input = format!(
            "update refs/heads/{branch} {new} {old}\nupdate {mark} {new}\n",
            new = new.unwrap_or(&zero),
            old = old.unwrap_or(&zero),
        );
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["update-ref", "--stdin"]);
        feed(&mut cmd, input.as_bytes()).await?.ok(&format!("actualizar la rama {branch}"))?;
        Ok(())
    }

    fn command_in(&self, git_dir: &Path, work_tree: Option<&Path>) -> Command {
        let mut cmd = command();
        cmd.arg("--git-dir").arg(git_dir).current_dir(work_tree.unwrap_or(&self.common));
        if let Some(path) = work_tree {
            cmd.arg("--work-tree").arg(path);
        }
        if !self.empty_tree.is_empty() {
            cmd.env("GIT_ATTR_SOURCE", &self.empty_tree);
        }
        cmd
    }

    async fn try_git(&self, args: &[&str]) -> Result<Output> {
        output(self.command_in(&self.common, None).args(args)).await
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        self.try_git(args).await?.ok(args[0])
    }

    async fn resolve(&self, rev: &str) -> Result<String> {
        check_name(rev)?;
        let out = self.try_git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")]).await?;
        out.ok(&format!("encontrar el commit {rev}"))
    }

    pub async fn head_of(&self, branch: &str) -> Result<String> {
        check_name(branch)?;
        self.resolve(&format!("refs/heads/{branch}"))
            .await
            .with_context(|| format!("no existe la rama {branch}"))
    }

    /// Crea (o recrea) el worktree y fusiona en él los commits de los predecesores.
    pub async fn prepare(&self, path: &Path, branch: &str, parents: &[String]) -> Result<Worktree> {
        let Some((first, others)) = parents.split_first() else {
            bail!("falta el commit de partida del worktree");
        };
        self.remove(path, branch).await?;
        let path = normalize(path)?;
        // Se fusiona antes de crear nada: un conflicto no deja restos.
        let mut base = self.resolve(first).await?;
        for parent in others {
            let parent = self.resolve(parent).await?;
            if self.is_ancestor(&base, &parent).await? {
                base = parent;
            } else {
                let message = format!("Stardust: integrar {parent} en {branch}");
                base = self.merge_commits(&base, &parent, &message).await?;
            }
        }
        let mut cmd = self.command_in(&self.common, None);
        self.set_branch(&path, branch, Some(&base), None).await?;
        cmd.args(["-c", "core.sparseCheckout=false", "worktree", "add", "--quiet"]);
        cmd.arg(&path).arg(branch);
        let added = output(&mut cmd).await.and_then(|out| out.ok("crear el worktree"));
        if let Err(error) = added {
            let _ = self.remove(&path, branch).await;
            return Err(error);
        }
        Ok(Worktree { path, branch: branch.into(), base })
    }

    /// Reutiliza el worktree del único predecesor para el nodo siguiente: rama nueva en `parent`,
    /// sin cambios sueltos pero con los archivos ignorados (`node_modules`…) ya instalados. Las
    /// ramas de los demás nodos no se tocan. Si el contenido no es de fiar, lo crea de nuevo.
    pub async fn reuse(&self, path: &Path, branch: &str, parent: &str) -> Result<Worktree> {
        check_name(branch)?;
        ensure!(branch != self.base_branch, "la rama de un nodo no puede ser la rama base");
        let path = normalize(path)?;
        let base = self.resolve(parent).await?;
        let old = self.own_branch(&path, branch).await?;
        if let Some((_, other)) = self.checkout_of(branch).await? {
            ensure!(other == path, "la rama {branch} está en uso en {}", other.display());
        }
        let cleaned = match git_dir_of(&self.common, &path)? {
            Some(git_dir) => self.clean(&path, &git_dir, &base).await.map(|()| git_dir),
            None => Err(anyhow::anyhow!("no hay worktree que reutilizar")),
        };
        let Ok(git_dir) = cleaned else {
            return self.prepare(&path, branch, &[base]).await;
        };
        self.set_branch(&path, branch, Some(&base), old.as_deref()).await?;
        let full = format!("refs/heads/{branch}");
        self.git_at(&git_dir, &["symbolic-ref", "HEAD", &full]).await?;
        self.git_at(&git_dir, &["read-tree", &base]).await?;
        Ok(Worktree { path, branch: branch.into(), base })
    }

    /// Rechaza repositorios anidados y archivos especiales, salvo donde el commit de partida ignora
    /// todo (`node_modules`, `target`…): ahí git no entra.
    async fn check_contents(&self, path: &Path, git_dir: &Path, base: &str) -> Result<()> {
        ensure_dir(path)?;
        let root = path.to_owned();
        let found = tokio::task::spawn_blocking(move || special_files(&root)).await??;
        if found.is_empty() {
            return Ok(());
        }
        let mut input = vec![];
        for file in &found {
            input.extend_from_slice(file.as_os_str().as_bytes());
            input.push(0);
        }
        let mut running =
            self.contained(path, git_dir, base, false, IGNORED_SCRIPT, &input).await?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let work = async {
            let ignored = read_capped(stdout, MAX_OUTPUT).await?;
            anyhow::Ok((ignored, running.wait().await?))
        };
        let result = timeout(Duration::from_secs(QUOTA.timeout_secs), work).await;
        running.finish().await?;
        let (ignored, code) = result.context("git tardó demasiado")??;
        ensure!(code == Some(0), "git no pudo comprobar qué archivos se ignoran");
        let ignored: HashSet<&[u8]> = ignored.split(|b| *b == 0).collect();
        if let Some(file) = found.iter().find(|f| !ignored.contains(f.as_os_str().as_bytes())) {
            let is_git = file.file_name().is_some_and(|n| n.eq_ignore_ascii_case(".git"));
            let (what, file) = match file.parent() {
                Some(dir) if is_git => ("un repositorio de git anidado", dir),
                _ => ("una tubería, un socket o un dispositivo", file.as_path()),
            };
            bail!(
                "{file:?} es {what} y no se puede guardar: bórralo o, si es una dependencia, \
                 ignóralo en el .gitignore de la rama base"
            );
        }
        Ok(())
    }

    async fn clean(&self, path: &Path, git_dir: &Path, base: &str) -> Result<()> {
        ensure_dir(path)?;
        let mut running = self.contained(path, git_dir, base, true, REUSE_SCRIPT, b"").await?;
        let code = timeout(TIMEOUT, running.wait()).await;
        running.finish().await?;
        ensure!(code?? == Some(0), "no se pudo limpiar el worktree");
        Ok(())
    }

    /// Git sobre un worktree sin leer su contenido.
    async fn git_at(&self, git_dir: &Path, args: &[&str]) -> Result<String> {
        output(self.command_in(git_dir, None).args(args)).await?.ok(args[0])
    }

    /// Guarda los cambios del nodo. Sin cambios devuelve el commit de partida.
    pub async fn commit(&self, worktree: &Worktree, message: &str) -> Result<Committed> {
        let path = normalize(&worktree.path)?;
        check_name(&worktree.branch)?;
        let git_dir =
            git_dir_of(&self.common, &path)?.context("el worktree no pertenece al repositorio")?;
        let base = self.resolve(&worktree.base).await?;
        self.check_contents(&path, &git_dir, &base).await?;

        let tree = self.import_tree(&path, &git_dir, &base).await?;
        if tree == self.git(&["rev-parse", "--verify", &format!("{base}^{{tree}}")]).await? {
            return Ok(Committed { commit: base, diff: DiffStat::default() });
        }
        // Segunda barrera: con un gitlink en la base, git entraría en ese directorio.
        let changes = self
            .git(&[
                "diff-tree",
                "-r",
                "--raw",
                "--no-renames",
                "--ignore-submodules=none",
                &base,
                &tree,
            ])
            .await?;
        ensure!(
            !changes.lines().any(|line| line.split(' ').nth(1) == Some("160000")),
            "los cambios incluyen un repositorio anidado o un submódulo: no se puede guardar"
        );
        let commit = self.commit_tree(&tree, &[&base], message).await?;
        self.set_branch(&path, &worktree.branch, Some(&commit), Some(&base)).await?;
        self.git_at(&git_dir, &["read-tree", &commit]).await?;
        let diff = self.diff_stat(&base, &commit).await?;
        Ok(Committed { commit, diff })
    }

    /// Calcula el árbol del worktree en el sandbox e importa sus objetos, comprobándolos como si
    /// llegaran de un remoto.
    async fn import_tree(&self, path: &Path, git_dir: &Path, base: &str) -> Result<String> {
        let mut running = self.contained(path, git_dir, base, false, COMMIT_SCRIPT, b"").await?;
        let stdout = running.child.stdout.take().context("git sin salida")?;
        let stderr = running.child.stderr.take().context("git sin salida")?;
        let mut import = self.command_in(&self.common, None);
        import.args(["index-pack", "--stdin", "--strict"]);
        import.arg(format!("--max-input-size={}", 2 * MAX_TOTAL));
        import.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());

        let work = async {
            let receive = async {
                let mut stdout = BufReader::new(stdout);
                let mut tree = String::new();
                (&mut stdout).take(100).read_line(&mut tree).await?;
                let tree = tree.trim_end().to_owned();
                if stdout.fill_buf().await?.is_empty() {
                    return Ok((tree, None));
                }
                let mut child = import.spawn().context("no se pudo ejecutar git")?;
                let mut stdin = child.stdin.take().context("git sin entrada")?;
                // Si index-pack lo rechaza, el motivo está en su salida de error.
                let _ = tokio::io::copy_buf(&mut stdout, &mut stdin).await;
                drop(stdin);
                let out = child.wait_with_output().await?;
                let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                anyhow::Ok((
                    tree,
                    Some(Output { code: out.status.code(), stdout: String::new(), stderr }),
                ))
            };
            let (received, stderr) = tokio::join!(receive, read_capped(stderr, 1 << 20));
            let (tree, imported) = received?;
            anyhow::Ok((tree, imported, stderr?, running.wait().await?))
        };
        let limit = Duration::from_secs(QUOTA.timeout_secs);
        let result = timeout(limit, work).await.context("git tardó demasiado en leer el worktree");
        running.finish().await?;
        let (tree, imported, stderr, code) = result??;
        ensure!(
            code != Some(90),
            "hay archivos nuevos de más de {} MiB, o más de {} MiB en total: bórralos o añádelos \
             a .gitignore",
            MAX_FILE >> 20,
            MAX_TOTAL >> 20
        );
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        Output { code, stdout: String::new(), stderr }.ok("guardar los cambios del worktree")?;
        if let Some(imported) = imported {
            imported.ok("importar los cambios del worktree")?;
        }
        ensure!(
            tree.len() == base.len() && tree.bytes().all(|b| b.is_ascii_hexdigit()),
            "git devolvió un árbol no válido"
        );
        Ok(tree)
    }

    fn diff_command(&self, format: &str, from: &str, to: &str) -> Command {
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["diff-tree", "-r", "-M", "--no-ext-diff", "--no-textconv", "--no-color"]);
        // Sin esto, `ignore = all` en .gitmodules ocultaría cambios a quien revisa.
        cmd.args(["--submodule=short", "--ignore-submodules=none", format, from, to]);
        cmd
    }

    pub async fn diff_stat(&self, from: &str, to: &str) -> Result<DiffStat> {
        let (from, to) = (self.resolve(from).await?, self.resolve(to).await?);
        let out = output(&mut self.diff_command("--numstat", &from, &to)).await?;
        let mut stat = DiffStat::default();
        for line in out.ok("comparar los commits")?.lines() {
            // En los binarios ambos valores son «-».
            let mut counts = line.split('\t').map(|n| n.parse().unwrap_or(0));
            stat.files += 1;
            stat.added += counts.next().unwrap_or(0);
            stat.removed += counts.next().unwrap_or(0);
        }
        Ok(stat)
    }

    /// Diff unificado, cortado a `max_bytes`; el booleano indica si se cortó. Los caracteres de
    /// control y bidi salen como `⟨U+202E⟩`.
    pub async fn diff(&self, from: &str, to: &str, max_bytes: usize) -> Result<(String, bool)> {
        let (from, to) = (self.resolve(from).await?, self.resolve(to).await?);
        let mut cmd = self.diff_command("-p", &from, &to);
        let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut bytes = vec![];
        let stdout = child.stdout.take().context("git sin salida")?;
        let read = async { stdout.take(max_bytes as u64 + 1).read_to_end(&mut bytes).await };
        timeout(TIMEOUT, read).await.context("git tardó demasiado")??;
        let mut cut = bytes.len() > max_bytes;
        if cut {
            child.kill().await?;
        } else {
            ensure!(child.wait().await?.success(), "git no pudo comparar los commits");
        }
        let mut diff = text::reveal(&String::from_utf8_lossy(&bytes));
        if diff.len() > max_bytes {
            diff.truncate(diff.floor_char_boundary(max_bytes));
            cut = true;
        }
        Ok((diff, cut))
    }

    /// Fusiona `commit` en `base_branch` y devuelve el commit resultante. Nunca pisa cambios
    /// sin guardar del usuario.
    ///
    /// El merge se calcula sin tocar ningún checkout; después la rama solo avanza, así que un
    /// fallo en cualquier punto deja todo como estaba.
    ///
    /// El segundo padre es un único commit con el árbol aprobado ([`squash`]), no la historia del
    /// agente.
    ///
    /// `expected_base` es el commit de la base con el que empezó el workflow y se mostró el diff.
    /// Si ya no está en la rama, `commit` traería de vuelta lo que el usuario retiró.
    pub async fn merge_into_base(
        &self,
        base_branch: &str,
        commit: &str,
        message: &str,
        expected_base: &str,
    ) -> Result<String> {
        let commit = self.resolve(commit).await?;
        let head = self.head_of(base_branch).await?;
        let expected = self.resolve(expected_base).await?;
        ensure!(
            self.is_ancestor(&expected, &head).await?,
            "la rama {base_branch} ya no contiene el commit del que partió el workflow ({expected}): \
             fusionar recuperaría commits retirados"
        );
        ensure!(
            self.is_ancestor(&expected, &commit).await?,
            "el commit {commit} no parte de la base del workflow"
        );
        let commit = squash(&self.common, &commit, &expected).await?;
        let checkout = self.checkout_of(base_branch).await?;
        if let Some((git_dir, path)) = &checkout {
            self.ensure_clean(git_dir, path).await?;
        }
        if self.is_ancestor(&commit, &head).await? {
            return Ok(head);
        }
        let merged = self.merge_commits(&head, &commit, message).await?;
        let Some((git_dir, path)) = checkout else {
            let branch = format!("refs/heads/{base_branch}");
            self.git(&["update-ref", "-m", "stardust: merge", &branch, &merged, &head]).await?;
            return Ok(merged);
        };
        // `--no-overwrite-ignore`: por defecto git pisa sin avisar los archivos ignorados.
        let mut cmd = self.command_in(&git_dir, Some(&path));
        cmd.args(["merge", "--quiet", "--ff-only", "--no-overwrite-ignore", "--no-autostash"]);
        cmd.args(["--no-verify-signatures", "--no-stat", &merged]);
        output(&mut cmd)
            .await?
            .ok(&format!("actualizar el checkout de {base_branch} en {}", path.display()))?;
        let now = self.head_of(base_branch).await?;
        ensure!(now == merged, "la rama {base_branch} cambió durante la fusión; revísala");
        Ok(merged)
    }

    /// Elimina el worktree y su rama. No falla si ya no existen.
    pub async fn remove(&self, path: &Path, branch: &str) -> Result<()> {
        check_name(branch)?;
        ensure!(branch != self.base_branch, "la rama de un nodo no puede ser la rama base");
        let path = normalize(path)?;
        ensure!(
            !self.root.starts_with(&path) && !self.common.starts_with(&path),
            "el worktree {} contiene el repositorio",
            path.display()
        );
        let tip = self.own_branch(&path, branch).await?;
        if tip.is_some()
            && let Some((_, other)) = self.checkout_of(branch).await?
        {
            ensure!(other == path, "la rama {branch} está en uso en {}", other.display());
        }
        let registered = git_dir_of(&self.common, &path)?.is_some();
        if exists(&path) {
            let empty = std::fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none());
            ensure!(
                registered || empty,
                "{} ya existe y no es un worktree de este repositorio",
                path.display()
            );
            // Lo borra `rm` y no git, que se fiaría del archivo `.git` del worktree.
            remove_dir(&path).await?;
        }
        if registered {
            let mut cmd = self.command_in(&self.common, None);
            cmd.args(["worktree", "remove", "--force", "--force"]).arg(&path);
            output(&mut cmd).await?.ok("eliminar el worktree")?;
        }
        if tip.is_some() {
            self.set_branch(&path, branch, None, tip.as_deref()).await?;
        }
        Ok(())
    }

    /// Directorio git y ruta del checkout que tiene la rama, si lo hay.
    async fn checkout_of(&self, branch: &str) -> Result<Option<(PathBuf, PathBuf)>> {
        let full = format!("refs/heads/{branch}");
        let mut git_dirs = vec![self.common.clone()];
        if let Ok(entries) = std::fs::read_dir(self.common.join("worktrees")) {
            git_dirs.extend(entries.filter_map(|e| Some(e.ok()?.path())));
        }
        // Durante un rebase HEAD no apunta a la rama, pero esta sigue en uso.
        for dir in &git_dirs {
            for state in ["rebase-merge", "rebase-apply"] {
                let head = std::fs::read_to_string(dir.join(state).join("head-name"));
                ensure!(
                    head.map_or(true, |h| h.trim() != full),
                    "hay un rebase de {branch} en curso; termínalo antes de fusionar"
                );
            }
        }
        let list = self.git(&["worktree", "list", "--porcelain", "-z"]).await?;
        for (i, entry) in list.split("\0\0").enumerate() {
            let mut fields = entry.split('\0');
            let path = fields.next().and_then(|f| f.strip_prefix("worktree "));
            let (Some(path), true) =
                (path, fields.any(|f| f.strip_prefix("branch ") == Some(&full)))
            else {
                continue;
            };
            if i > 0 {
                let path = PathBuf::from(path);
                let dir = git_dir_of(&self.common, &path)?
                    .context("worktree de la rama base no válido")?;
                return Ok(Some((dir, path)));
            }
            // git deduce la ruta del checkout principal; solo es fiable si `common` es su `.git`.
            if self.git_dir == self.common {
                return Ok(Some((self.common.clone(), self.root.clone())));
            }
            ensure!(
                self.common.file_name() == Some(OsStr::new(".git")),
                "no se puede localizar el checkout de {branch}"
            );
            return Ok(Some((self.common.clone(), path.into())));
        }
        Ok(None)
    }

    async fn ensure_clean(&self, git_dir: &Path, path: &Path) -> Result<()> {
        let states = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_START",
            "rebase-merge",
            "rebase-apply",
            "index.lock",
        ];
        for state in states {
            ensure!(
                !git_dir.join(state).exists(),
                "hay una operación de git en curso en {} ({state}); termínala antes de fusionar",
                path.display()
            );
        }
        let mut cmd = self.command_in(git_dir, Some(path));
        cmd.args(["status", "--porcelain", "--untracked-files=no", "--ignore-submodules=all"]);
        let changes = output(&mut cmd).await?.ok("comprobar el checkout")?;
        ensure!(
            changes.is_empty(),
            "hay cambios sin guardar en {}; guárdalos o descártalos antes de fusionar:\n{}",
            path.display(),
            text::truncate(text::clean(&changes), 1000)
        );
        Ok(())
    }

    async fn is_ancestor(&self, a: &str, b: &str) -> Result<bool> {
        let out = self.try_git(&["merge-base", "--is-ancestor", a, b]).await?;
        match out.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => out.ok("comparar los commits").map(|_| false),
        }
    }

    /// Crea el commit de fusión sin tocar ramas ni checkouts.
    async fn merge_commits(&self, ours: &str, theirs: &str, message: &str) -> Result<String> {
        if self.is_ancestor(theirs, ours).await? {
            return Ok(ours.into());
        }
        let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", ours, theirs];
        let out = self.try_git(&args).await?;
        if out.code == Some(1) {
            let files = out.stdout.lines().skip(1).collect::<Vec<_>>().join(", ");
            bail!("conflicto al fusionar {theirs} en: {}", text::one_line(&files, 1000));
        }
        let tree = out.ok("fusionar los commits")?;
        self.commit_tree(&tree, &[ours, theirs], message).await
    }

    async fn commit_tree(&self, tree: &str, parents: &[&str], message: &str) -> Result<String> {
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["commit-tree", "--no-gpg-sign", "-F", "-"]);
        for parent in parents {
            cmd.args(["-p", parent]);
        }
        cmd.arg(tree);
        let has_identity = self.git(&["config", "user.name"]).await.is_ok_and(|v| !v.is_empty())
            && self.git(&["config", "user.email"]).await.is_ok_and(|v| !v.is_empty());
        if !has_identity {
            for who in ["AUTHOR", "COMMITTER"] {
                cmd.env(format!("GIT_{who}_NAME"), "Stardust");
                cmd.env(format!("GIT_{who}_EMAIL"), "stardust@localhost");
            }
        }
        feed(&mut cmd, message.as_bytes()).await?.ok("crear el commit")
    }
}

fn ensure_dir(path: &Path) -> Result<()> {
    let is_dir = path.symlink_metadata().is_ok_and(|m| m.is_dir());
    ensure!(is_dir, "el worktree {} ya no es un directorio", path.display());
    Ok(())
}

/// Borra un árbol hostil: `rm` y `chmod -R` no siguen enlaces y aguantan cualquier profundidad.
async fn remove_dir(path: &Path) -> Result<()> {
    let run = async |program: &str, args: &[&str]| {
        let mut cmd = Command::new(program);
        cmd.args(args).arg("--").arg(path).stdin(Stdio::null()).kill_on_drop(true);
        cmd.output().await
    };
    if !run("rm", &["-rf"]).await?.status.success() {
        // El agente puede haber dejado directorios sin permiso de escritura.
        run("chmod", &["-R", "u+rwX"]).await?;
        run("rm", &["-rf"]).await?;
    }
    ensure!(!exists(path), "no se pudo borrar {}", path.display());
    Ok(())
}
