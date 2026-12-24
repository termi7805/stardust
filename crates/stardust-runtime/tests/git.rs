//! Pruebas con repositorios reales en directorios temporales.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

use stardust_core::DiffStat;
use stardust_runtime::git::Repo;
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "Ana"]);
        git(&root, &["config", "user.email", "ana@example.com"]);
        fs::write(root.join("a.txt"), "uno\n").unwrap();
        fs::write(root.join("b.txt"), "uno\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "inicio"]);
        Self { dir, root }
    }

    async fn open(&self) -> Repo {
        Repo::open(&self.root, "main").await.unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "main"])
    }

    /// Commit de un nodo con un archivo cambiado, partiendo de `parents`.
    async fn node(&self, name: &str, parents: &[String], file: &str, text: &str) -> String {
        let repo = self.open().await;
        let wt = repo.prepare(&self.path(name), &format!("sd/{name}"), parents).await.unwrap();
        fs::write(wt.path.join(file), text).unwrap();
        repo.commit(&wt, name).await.unwrap().commit
    }

    /// Programa que deja constancia de haberse ejecutado.
    fn trap(&self) -> (String, PathBuf) {
        let (script, mark) = (self.path("trap.sh"), self.path("EJECUTADO"));
        fs::write(&script, format!("#!/bin/sh\ntouch '{}'\ncat\n", mark.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        (script.display().to_string(), mark)
    }
}

#[tokio::test]
async fn prepares_commits_and_recreates() {
    let f = Fixture::new();
    let repo = f.open().await;
    let base = f.head();
    let path = f.path("wt/nodo");
    let wt = repo.prepare(&path, "sd/n", std::slice::from_ref(&base)).await.unwrap();
    assert_eq!((&wt.path, &wt.base), (&path, &base));

    let same = repo.commit(&wt, "nada").await.unwrap();
    assert_eq!((same.commit, same.diff), (base.clone(), DiffStat::default()));

    fs::write(path.join("a.txt"), "uno\ndos\n").unwrap();
    fs::remove_file(path.join("b.txt")).unwrap();
    fs::write(path.join("--raro\n.txt"), "x\n").unwrap();
    let done = repo.commit(&wt, "-m mensaje").await.unwrap();
    assert_eq!(done.diff, DiffStat { files: 3, added: 2, removed: 1 });
    assert_eq!(git(&f.root, &["rev-parse", "sd/n^"]), base);
    assert_eq!(git(&f.root, &["log", "-1", "--format=%an|%B", "sd/n"]), "Ana|-m mensaje");
    assert_eq!(f.head(), base, "la base no se toca");

    // Restos difíciles del intento anterior: sin permisos y con el enlace a git destruido.
    fs::create_dir_all(path.join("ro/dir")).unwrap();
    fs::write(path.join("ro/dir/x"), "").unwrap();
    fs::set_permissions(path.join("ro/dir"), fs::Permissions::from_mode(0o500)).unwrap();
    fs::remove_file(path.join(".git")).unwrap();
    let again = repo.prepare(&path, "sd/n", std::slice::from_ref(&base)).await.unwrap();
    assert_eq!(again.base, base);
    assert!(path.join("b.txt").exists() && !path.join("ro").exists());

    repo.remove(&path, "sd/n").await.unwrap();
    repo.remove(&path, "sd/n").await.unwrap();
    assert!(!path.exists());
    assert_eq!(git(&f.root, &["branch", "--list", "sd/*"]), "");
}

#[tokio::test]
async fn merges_parents_or_fails_cleanly() {
    let f = Fixture::new();
    let base = f.head();
    let a = f.node("a", std::slice::from_ref(&base), "a.txt", "de a\n").await;
    let b = f.node("b", std::slice::from_ref(&base), "b.txt", "de b\n").await;
    let clash = f.node("c", std::slice::from_ref(&base), "a.txt", "de c\n").await;
    let repo = f.open().await;

    let wt = repo.prepare(&f.path("ab"), "sd/ab", &[a.clone(), b]).await.unwrap();
    assert_eq!(fs::read_to_string(wt.path.join("a.txt")).unwrap(), "de a\n");
    assert_eq!(fs::read_to_string(wt.path.join("b.txt")).unwrap(), "de b\n");
    assert_eq!(git(&f.root, &["rev-parse", "sd/ab"]), wt.base);

    let error = repo.prepare(&f.path("ac"), "sd/ac", &[a, clash]).await.unwrap_err().to_string();
    assert!(error.contains("conflicto") && error.contains("a.txt"), "{error}");
    assert!(!f.path("ac").exists());
    assert_eq!(git(&f.root, &["branch", "--list", "sd/ac"]), "");
}

#[tokio::test]
async fn merges_exact_commit_into_clean_checkout() {
    let f = Fixture::new();
    let base = f.head();
    let seen = f.node("n", std::slice::from_ref(&base), "a.txt", "revisado\n").await;
    // La rama del nodo avanza después de la revisión.
    git(&f.path("n"), &["commit", "-q", "--allow-empty", "-m", "posterior"]);
    fs::write(f.root.join("suelto.txt"), "mío").unwrap();
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "la base avanza"]);
    let head = f.head();

    let repo = f.open().await;
    let merged = repo.merge_into_base("main", &seen, "Fusión").await.unwrap();
    assert_eq!(f.head(), merged);
    assert_eq!(
        git(&f.root, &["rev-parse", "main^1", "main^2"]),
        format!("{head}\n{seen}"),
        "conserva el historial y fusiona justo lo revisado"
    );
    assert_eq!(fs::read_to_string(f.root.join("a.txt")).unwrap(), "revisado\n");
    assert_eq!(git(&f.root, &["status", "--porcelain"]), "?? suelto.txt");
    // Repetirlo no crea otro commit.
    assert_eq!(repo.merge_into_base("main", &seen, "Fusión").await.unwrap(), merged);
}

#[tokio::test]
async fn never_overwrites_user_changes() {
    let f = Fixture::new();
    let base = f.head();
    let commit = f.node("n", std::slice::from_ref(&base), "nuevo.txt", "agente\n").await;
    let repo = f.open().await;
    let refused = async |why: &str| {
        let error = repo.merge_into_base("main", &commit, "x").await.unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert_eq!(f.head(), base);
    };

    fs::write(f.root.join("b.txt"), "a medias\n").unwrap();
    refused("sin guardar").await;
    git(&f.root, &["add", "b.txt"]);
    refused("sin guardar").await;
    assert_eq!(fs::read_to_string(f.root.join("b.txt")).unwrap(), "a medias\n");
    git(&f.root, &["reset", "-q", "--hard"]);

    // Sin seguimiento o ignorado, si choca se conserva.
    fs::write(f.root.join("nuevo.txt"), "mío\n").unwrap();
    refused("actualizar el checkout").await;
    fs::write(f.root.join(".git/info/exclude"), "nuevo.txt\n").unwrap();
    refused("actualizar el checkout").await;
    assert_eq!(fs::read_to_string(f.root.join("nuevo.txt")).unwrap(), "mío\n");
    fs::remove_file(f.root.join("nuevo.txt")).unwrap();

    fs::write(f.root.join(".git/MERGE_HEAD"), &base).unwrap();
    refused("en curso").await;
    fs::remove_file(f.root.join(".git/MERGE_HEAD")).unwrap();
    repo.merge_into_base("main", &commit, "x").await.unwrap();
}

#[tokio::test]
async fn conflicting_merge_changes_nothing() {
    let f = Fixture::new();
    let commit = f.node("n", &[f.head()], "a.txt", "agente\n").await;
    fs::write(f.root.join("a.txt"), "usuario\n").unwrap();
    git(&f.root, &["commit", "-q", "-am", "usuario"]);
    let head = f.head();
    let error = f.open().await.merge_into_base("main", &commit, "x").await.unwrap_err();
    assert!(error.to_string().contains("a.txt"), "{error}");
    assert_eq!(f.head(), head);
    assert_eq!(git(&f.root, &["status", "--porcelain"]), "");
    assert!(!f.root.join(".git/MERGE_HEAD").exists());
}

#[tokio::test]
async fn merges_when_base_is_elsewhere() {
    let f = Fixture::new();
    let base = f.head();
    let one = f.node("n1", std::slice::from_ref(&base), "a.txt", "1\n").await;
    let two = f.node("n2", std::slice::from_ref(&base), "b.txt", "2\n").await;
    // En ningún checkout: el actual, sucio y en otra rama, no se toca.
    git(&f.root, &["switch", "-q", "-c", "otra"]);
    fs::write(f.root.join("a.txt"), "a medias\n").unwrap();
    let repo = f.open().await;
    let merged = repo.merge_into_base("main", &one, "x").await.unwrap();
    assert_eq!(f.head(), merged);
    assert_eq!(git(&f.root, &["show", "main:a.txt"]), "1");
    assert_eq!(git(&f.root, &["status", "--porcelain"]), "M a.txt");

    // En otro worktree.
    let other = f.path("otro");
    git(&f.root, &["worktree", "add", "-q", other.to_str().unwrap(), "main"]);
    fs::write(other.join("a.txt"), "a medias\n").unwrap();
    assert!(repo.merge_into_base("main", &two, "x").await.is_err());
    git(&other, &["checkout", "-q", "a.txt"]);
    repo.merge_into_base("main", &two, "x").await.unwrap();
    assert_eq!(fs::read_to_string(other.join("b.txt")).unwrap(), "2\n");
    assert_eq!(git(&other, &["status", "--porcelain"]), "");
}

/// Nada de lo que controla el agente ni los hooks del repositorio se ejecuta.
#[tokio::test]
async fn hostile_content_runs_nothing() {
    let f = Fixture::new();
    let (trap, mark) = f.trap();
    let base = f.head();
    for hook in [
        "post-checkout",
        "pre-commit",
        "post-commit",
        "pre-merge-commit",
        "post-merge",
        "reference-transaction",
        "post-index-change",
        "commit-msg",
    ] {
        fs::create_dir_all(f.root.join(".git/hooks")).unwrap();
        fs::copy(&trap, f.root.join(".git/hooks").join(hook)).unwrap();
    }
    for key in [
        "core.fsmonitor",
        "filter.x.clean",
        "filter.x.smudge",
        "filter.x.process",
        "merge.x.driver",
        "diff.x.textconv",
        "diff.x.command",
        "diff.external",
        "gpg.program",
        "core.pager",
        "core.editor",
    ] {
        git(&f.root, &["config", key, &trap]);
    }
    git(&f.root, &["config", "commit.gpgSign", "true"]);
    fs::remove_file(&mark).ok();

    let repo = f.open().await;
    let wt = repo.prepare(&f.path("n"), "sd/n", std::slice::from_ref(&base)).await.unwrap();
    // `.git` manipulado: apunta a un repositorio del agente con configuración hostil.
    let evil = f.path("evil");
    git(f.dir.path(), &["init", "-q", evil.to_str().unwrap()]);
    git(&evil, &["config", "core.fsmonitor", &trap]);
    fs::write(wt.path.join(".git"), format!("gitdir: {}/.git\n", evil.display())).unwrap();
    fs::write(wt.path.join(".gitattributes"), "* filter=x merge=x diff=x\nb.txt -diff\n").unwrap();
    fs::write(wt.path.join("a.txt"), "agente\n").unwrap();
    fs::write(wt.path.join("b.txt"), "puerta\u{202e} trasera\u{1b}[8m\n").unwrap();
    let done = repo.commit(&wt, "x").await.unwrap();
    assert_eq!(done.diff.files, 3);
    assert_eq!(git(&evil, &["for-each-ref"]), "", "el repositorio del agente no recibe nada");

    let (diff, cut) = repo.diff(&base, &done.commit, 1 << 20).await.unwrap();
    assert!(!cut);
    // `-diff` no oculta el archivo y los caracteres engañosos se ven.
    assert!(diff.contains("+puerta⟨U+202E⟩ trasera⟨U+001B⟩[8m"), "{diff}");
    let (diff, cut) = repo.diff(&base, &done.commit, 10).await.unwrap();
    assert!(cut && diff.len() <= 10);

    repo.merge_into_base("main", &done.commit, "x").await.unwrap();
    // Ambos lados cambian `a.txt`: sin protección se usaría el driver de merge.
    let side = f.node("side", std::slice::from_ref(&base), "a.txt", "otro\n").await;
    assert!(repo.merge_into_base("main", &side, "x").await.is_err());
    repo.remove(&wt.path, "sd/n").await.unwrap();
    assert!(!mark.exists(), "se ejecutó un programa controlado por el repositorio o el agente");
}

#[tokio::test]
async fn nested_repositories_are_rejected() {
    let f = Fixture::new();
    let (trap, mark) = f.trap();
    let base = f.head();
    let nest = |path: &Path| {
        fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]);
        git(path, &["config", "user.name", "x"]);
        git(path, &["config", "user.email", "x"]);
        git(path, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(path, &["config", "core.fsmonitor", &trap]);
    };
    let repo = f.open().await;
    let wt = repo.prepare(&f.path("n"), "sd/n", &[base]).await.unwrap();
    nest(&wt.path.join("dep"));
    let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
    assert!(error.contains("dep"), "{error}");

    // Un submódulo de la base que el agente rellena con su propio repositorio.
    let gitlink = format!("160000,{},sub", f.head());
    git(&f.root, &["update-index", "--add", "--cacheinfo", &gitlink]);
    git(&f.root, &["commit", "-q", "-m", "submódulo"]);
    let wt = repo.prepare(&f.path("n"), "sd/n", &[f.head()]).await.unwrap();
    fs::write(wt.path.join("a.txt"), "cambio\n").unwrap();
    repo.commit(&wt, "submódulo vacío").await.unwrap();
    let wt = repo.prepare(&f.path("n"), "sd/n", &[f.head()]).await.unwrap();
    nest(&wt.path.join("sub"));
    fs::write(wt.path.join(".gitmodules"), "[submodule \"sub\"]\npath=sub\nurl=x\nignore=none\n")
        .unwrap();
    assert!(repo.commit(&wt, "x").await.unwrap_err().to_string().contains("sub"));
    assert!(!mark.exists());
}

#[tokio::test]
async fn refuses_options_and_foreign_directories() {
    let f = Fixture::new();
    let repo = f.open().await;
    let base = f.head();
    assert!(Repo::open(&f.root, "no-existe").await.is_err());
    assert!(Repo::open(f.dir.path().parent().unwrap().parent().unwrap(), "--all").await.is_err());
    for bad in ["--output=x", "-x", "HEAD~1", "a:b", "@{u}", "", "main^", "a b"] {
        let list = [bad.to_owned()];
        assert!(repo.head_of(bad).await.is_err(), "{bad}");
        assert!(repo.diff_stat(bad, &base).await.is_err(), "{bad}");
        assert!(repo.merge_into_base("main", bad, "x").await.is_err(), "{bad}");
        assert!(repo.prepare(&f.path("n"), "sd/n", &list).await.is_err(), "{bad}");
        assert!(
            repo.prepare(&f.path("n"), bad, std::slice::from_ref(&base)).await.is_err(),
            "{bad}"
        );
    }
    // No borra carpetas ajenas, el repositorio ni la rama base.
    let mine = f.path("mío");
    fs::create_dir(&mine).unwrap();
    fs::write(mine.join("x"), "x").unwrap();
    for (path, branch) in [(&mine, "sd/n"), (&f.root, "sd/n"), (&f.path("n"), "main")] {
        assert!(repo.remove(path, branch).await.is_err(), "{}", path.display());
    }
    let link = f.path("enlace");
    symlink(&mine, &link).unwrap();
    assert!(repo.remove(&link, "sd/n").await.is_err());
    assert!(mine.join("x").exists() && f.root.join("a.txt").exists());
}

#[tokio::test]
async fn falls_back_to_stardust_identity() {
    let f = Fixture::new();
    git(&f.root, &["config", "user.name", ""]);
    let commit = f.node("n", &[f.head()], "a.txt", "x\n").await;
    let who = git(&f.root, &["log", "-1", "--format=%an <%ae> %cn", &commit]);
    assert_eq!(who, "Stardust <stardust@localhost> Stardust");
}
