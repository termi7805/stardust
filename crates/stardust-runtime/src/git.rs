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

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::DiffStat;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

use crate::text;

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
];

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

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Output {
    fn ok(self, action: &str) -> Result<String> {
        if self.code == Some(0) {
            return Ok(self.stdout.trim_end_matches('\n').to_owned());
        }
        bail!("git no pudo {action}: {}", text::truncate(text::clean(self.stderr.trim()), 2000))
    }
}

fn command() -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .arg("--no-pager");
    for entry in CONFIG {
        cmd.args(["-c", entry]);
    }
    cmd
}

async fn output(cmd: &mut Command) -> Result<Output> {
    let out = cmd.output().await.context("no se pudo ejecutar git")?;
    Ok(Output {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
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
fn check_name(name: &str) -> Result<()> {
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
        repo.head_of(base_branch).await?;
        Ok(repo)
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
        cmd.args(["worktree", "add", "--quiet", "--no-track", "-b", branch]).arg(&path).arg(&base);
        if let Err(error) = output(&mut cmd).await?.ok("crear el worktree") {
            let _ = self.remove(&path, branch).await;
            return Err(error);
        }
        Ok(Worktree { path, branch: branch.into(), base })
    }

    /// Reutiliza el worktree del único predecesor para el nodo siguiente: rama nueva en `parent`,
    /// sin cambios sueltos pero con los archivos ignorados (`node_modules`…) ya instalados.
    pub async fn reuse(&self, path: &Path, branch: &str, parent: &str) -> Result<Worktree> {
        self.prepare(path, branch, &[parent.to_owned()]).await
    }

    /// Guarda los cambios del nodo. Sin cambios devuelve el commit de partida.
    pub async fn commit(&self, worktree: &Worktree, message: &str) -> Result<Committed> {
        let path = normalize(&worktree.path)?;
        let is_dir = path.symlink_metadata().is_ok_and(|m| m.is_dir());
        ensure!(is_dir, "el worktree {} ya no es un directorio", path.display());
        let git_dir =
            git_dir_of(&self.common, &path)?.context("el worktree no pertenece al repositorio")?;
        let base = self.resolve(&worktree.base).await?;
        let git = async |args: &[&str]| {
            output(self.command_in(&git_dir, Some(&path)).args(args)).await?.ok(args[0])
        };

        // git entra en los repositorios anidados con la configuración de estos, que puede
        // ejecutar programas. Hay que detectarlos antes de `git add`.
        let untracked = git(&["ls-files", "-z", "--others", "--exclude-standard"]).await?;
        let index = git(&["ls-files", "-z", "--stage"]).await?;
        let submodules = index
            .split('\0')
            .filter(|entry| entry.starts_with("160000 "))
            .filter_map(|entry| Some(entry.split_once('\t')?.1))
            .filter(|entry| exists(&path.join(entry).join(".git")));
        if let Some(nested) =
            untracked.split('\0').filter(|f| f.ends_with('/')).chain(submodules).next()
        {
            bail!("hay un repositorio de git anidado en {:?}: no se puede guardar", nested);
        }

        git(&["add", "--all", "--", "."]).await?;
        let tree = git(&["write-tree"]).await?;
        if tree == self.git(&["rev-parse", "--verify", &format!("{base}^{{tree}}")]).await? {
            return Ok(Committed { commit: base, diff: DiffStat::default() });
        }
        let commit = self.commit_tree(&tree, &[&base], message).await?;
        let branch = format!("refs/heads/{}", worktree.branch);
        check_name(&worktree.branch)?;
        self.git(&["update-ref", &branch, &commit, &base]).await?;
        let diff = self.diff_stat(&base, &commit).await?;
        Ok(Committed { commit, diff })
    }

    fn diff_command(&self, format: &str, from: &str, to: &str) -> Command {
        let mut cmd = self.command_in(&self.common, None);
        cmd.args(["diff-tree", "-r", "-M", "--no-ext-diff", "--no-textconv", "--no-color"]);
        cmd.args(["--submodule=short", format, from, to]);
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
        stdout.take(max_bytes as u64 + 1).read_to_end(&mut bytes).await?;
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
    pub async fn merge_into_base(
        &self,
        base_branch: &str,
        commit: &str,
        message: &str,
    ) -> Result<String> {
        let commit = self.resolve(commit).await?;
        let head = self.head_of(base_branch).await?;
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
        let full = format!("refs/heads/{branch}");
        if self.try_git(&["show-ref", "--verify", "--quiet", &full]).await?.code == Some(0) {
            self.git(&["branch", "--quiet", "-D", "--", branch]).await?;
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
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().context("no se pudo ejecutar git")?;
        let mut stdin = child.stdin.take().context("git sin entrada")?;
        stdin.write_all(message.as_bytes()).await?;
        drop(stdin);
        let out = child.wait_with_output().await?;
        Output {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
        .ok("crear el commit")
    }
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
