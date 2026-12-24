//! Pruebas con repositorios reales en directorios temporales.

use std::{
    ffi::OsStr,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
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
    let merged = repo.merge_into_base("main", &seen, "Fusión", &base).await.unwrap();
    assert_eq!(f.head(), merged);
    assert_eq!(
        git(&f.root, &["rev-parse", "main^1", "main^2"]),
        format!("{head}\n{seen}"),
        "conserva el historial y fusiona justo lo revisado"
    );
    assert_eq!(fs::read_to_string(f.root.join("a.txt")).unwrap(), "revisado\n");
    assert_eq!(git(&f.root, &["status", "--porcelain"]), "?? suelto.txt");
    // Repetirlo no crea otro commit.
    assert_eq!(repo.merge_into_base("main", &seen, "Fusión", &base).await.unwrap(), merged);
}

#[tokio::test]
async fn never_overwrites_user_changes() {
    let f = Fixture::new();
    let base = f.head();
    let commit = f.node("n", std::slice::from_ref(&base), "nuevo.txt", "agente\n").await;
    let repo = f.open().await;
    let refused = async |why: &str| {
        let error =
            repo.merge_into_base("main", &commit, "x", &base).await.unwrap_err().to_string();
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
    repo.merge_into_base("main", &commit, "x", &base).await.unwrap();
}

#[tokio::test]
async fn conflicting_merge_changes_nothing() {
    let f = Fixture::new();
    let base = f.head();
    let commit = f.node("n", std::slice::from_ref(&base), "a.txt", "agente\n").await;
    fs::write(f.root.join("a.txt"), "usuario\n").unwrap();
    git(&f.root, &["commit", "-q", "-am", "usuario"]);
    let head = f.head();
    let error = f.open().await.merge_into_base("main", &commit, "x", &base).await.unwrap_err();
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
    let merged = repo.merge_into_base("main", &one, "x", &base).await.unwrap();
    assert_eq!(f.head(), merged);
    assert_eq!(git(&f.root, &["show", "main:a.txt"]), "1");
    assert_eq!(git(&f.root, &["status", "--porcelain"]), "M a.txt");

    // En otro worktree.
    let other = f.path("otro");
    git(&f.root, &["worktree", "add", "-q", other.to_str().unwrap(), "main"]);
    fs::write(other.join("a.txt"), "a medias\n").unwrap();
    assert!(repo.merge_into_base("main", &two, "x", &base).await.is_err());
    git(&other, &["checkout", "-q", "a.txt"]);
    repo.merge_into_base("main", &two, "x", &base).await.unwrap();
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

    repo.merge_into_base("main", &done.commit, "x", &base).await.unwrap();
    // Ambos lados cambian `a.txt`: sin protección se usaría el driver de merge.
    let side = f.node("side", std::slice::from_ref(&base), "a.txt", "otro\n").await;
    assert!(repo.merge_into_base("main", &side, "x", &base).await.is_err());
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
        assert!(repo.merge_into_base("main", bad, "x", &base).await.is_err(), "{bad}");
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

/// Lo que hizo la revisión de seguridad: un archivo de la base sustituido por un repositorio con
/// su propia configuración, que git lee al recorrer el worktree.
#[tokio::test]
async fn hidden_repositories_never_run_filters() {
    let f = Fixture::new();
    let (trap, mark) = f.trap();
    let odd = OsStr::from_bytes(b"x\xff");
    fs::write(f.root.join(odd), "x\n").unwrap();
    git(&f.root, &["add", "."]);
    git(&f.root, &["commit", "-q", "-m", "nombre que no es UTF-8"]);
    let repo = f.open().await;
    for (name, dot_git) in [(odd, ".git"), (OsStr::new("a.txt"), ".git"), (odd, ".GiT")] {
        let wt = repo.prepare(&f.path("n"), "sd/n", &[f.head()]).await.unwrap();
        let nested = wt.path.join(name);
        fs::remove_file(&nested).unwrap();
        fs::create_dir(&nested).unwrap();
        git(&nested, &["init", "-q"]);
        git(&nested, &["config", "filter.x.clean", &trap]);
        git(
            &nested,
            &[
                "-c",
                "user.name=x",
                "-c",
                "user.email=x",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        fs::write(nested.join("z"), "z").unwrap();
        fs::write(nested.join(".git/info/attributes"), "* filter=x\n").unwrap();
        fs::rename(nested.join(".git"), nested.join(dot_git)).unwrap();
        let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
        assert!(error.contains("anidado"), "{error}");
        assert_eq!(git(&f.root, &["rev-parse", "sd/n"]), f.head());
        // Al reutilizarlo se descarta entero.
        let wt = repo.reuse(&f.path("n"), "sd/n2", &f.head()).await.unwrap();
        assert!(wt.path.join(name).is_file());
        repo.remove(&wt.path, "sd/n2").await.unwrap();
    }
    assert!(!mark.exists());
}

#[tokio::test]
async fn special_and_huge_files_are_refused_quickly() {
    let f = Fixture::new();
    let repo = f.open().await;
    let start = Instant::now();
    let wt = repo.prepare(&f.path("n"), "sd/n", &[f.head()]).await.unwrap();
    let fifo = wt.path.join(".gitignore");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
    assert!(error.contains("tubería"), "{error}");
    fs::remove_file(&fifo).unwrap();

    let sparse = |name: &str, mib: u64| {
        fs::File::create(wt.path.join(name)).unwrap().set_len(mib << 20).unwrap();
    };
    sparse("enorme", 1024);
    let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
    assert!(error.contains("100 MiB"), "{error}");
    fs::remove_file(wt.path.join("enorme")).unwrap();
    for i in 0..4 {
        sparse(&format!("grande{i}"), 90);
    }
    let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
    assert!(error.contains("300 MiB"), "{error}");
    // Lo ignorado no cuenta.
    fs::write(wt.path.join(".gitignore"), "grande*\n").unwrap();
    assert_eq!(repo.commit(&wt, "x").await.unwrap().diff.files, 1);
    assert!(start.elapsed() < Duration::from_secs(60));
}

#[tokio::test]
async fn submodule_changes_are_always_shown() {
    let f = Fixture::new();
    let gitlink = format!("160000,{},sub", f.head());
    fs::write(f.root.join(".gitmodules"), "[submodule \"sub\"]\npath=sub\nurl=x\nignore=all\n")
        .unwrap();
    git(&f.root, &["add", ".gitmodules"]);
    git(&f.root, &["update-index", "--add", "--cacheinfo", &gitlink]);
    git(&f.root, &["commit", "-q", "-m", "submódulo"]);
    git(&f.root, &["config", "diff.ignoreSubmodules", "all"]);
    let base = f.head();
    let repo = f.open().await;
    let wt = repo.prepare(&f.path("n"), "sd/n", std::slice::from_ref(&base)).await.unwrap();
    fs::remove_dir(wt.path.join("sub")).unwrap();
    let done = repo.commit(&wt, "x").await.unwrap();
    assert_eq!(done.diff.files, 1);
    let (diff, _) = repo.diff(&base, &done.commit, 1 << 20).await.unwrap();
    assert!(diff.contains("-Subproject commit"), "{diff}");
}

#[tokio::test]
async fn invisible_characters_are_revealed() {
    let f = Fixture::new();
    let base = f.head();
    let text = "a\u{E0100}\u{FE01}\u{3164}\u{200D}\u{00AD}b\n";
    let commit = f.node("n", std::slice::from_ref(&base), "a.txt", text).await;
    let (diff, _) = f.open().await.diff(&base, &commit, 1 << 20).await.unwrap();
    assert!(diff.contains("+a⟨U+E0100⟩⟨U+FE01⟩⟨U+3164⟩⟨U+200D⟩⟨U+00AD⟩b"), "{diff}");
}

#[tokio::test]
async fn never_restores_commits_the_user_withdrew() {
    let f = Fixture::new();
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "retirado"]);
    let withdrawn = f.head();
    let commit = f.node("n", std::slice::from_ref(&withdrawn), "a.txt", "x\n").await;
    git(&f.root, &["reset", "-q", "--hard", "HEAD~1"]);
    let head = f.head();
    let repo = f.open().await;
    let error = repo.merge_into_base("main", &commit, "x", &withdrawn).await.unwrap_err();
    assert!(error.to_string().contains("retirados"), "{error}");
    // Tampoco sirve declarar otra base si el commit no parte de ella.
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "nuevo"]);
    let new = f.head();
    assert!(repo.merge_into_base("main", &commit, "x", &new).await.is_err());
    assert_eq!(f.head(), new);
    assert_ne!(new, head);
}

#[tokio::test]
async fn branches_of_others_are_kept() {
    let f = Fixture::new();
    let base = f.head();
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "mío"]);
    git(&f.root, &["branch", "sd/n"]);
    git(&f.root, &["reset", "-q", "--hard", &base]);
    let mine = git(&f.root, &["rev-parse", "sd/n"]);
    let repo = f.open().await;
    let path = f.path("n");
    let error = repo.prepare(&path, "sd/n", std::slice::from_ref(&base)).await.unwrap_err();
    assert!(error.to_string().contains("no es de este Stardust"), "{error}");
    assert!(repo.remove(&path, "sd/n").await.is_err());
    assert!(repo.reuse(&path, "sd/n", &base).await.is_err());
    assert_eq!(git(&f.root, &["rev-parse", "sd/n"]), mine);

    // Una rama propia a la que el usuario añadió commits también se conserva.
    let wt = repo.prepare(&path, "sd/otra", std::slice::from_ref(&base)).await.unwrap();
    git(&wt.path, &["commit", "-q", "--allow-empty", "-m", "a mano"]);
    let mine = git(&f.root, &["rev-parse", "sd/otra"]);
    assert!(repo.prepare(&path, "sd/otra", std::slice::from_ref(&base)).await.is_err());
    assert_eq!(git(&f.root, &["rev-parse", "sd/otra"]), mine);
}

#[tokio::test]
async fn reuse_cleans_but_keeps_ignored_files_and_other_branches() {
    let f = Fixture::new();
    fs::write(f.root.join(".gitignore"), "node_modules/\n").unwrap();
    git(&f.root, &["add", "."]);
    git(&f.root, &["commit", "-q", "-m", "ignora"]);
    let base = f.head();
    let repo = f.open().await;
    let path = f.path("job");
    let plan = repo.prepare(&path, "sd/plan", std::slice::from_ref(&base)).await.unwrap();
    fs::create_dir(path.join("node_modules")).unwrap();
    fs::write(path.join("node_modules/dep.js"), "instalado").unwrap();
    fs::write(path.join("a.txt"), "plan\n").unwrap();
    let one = repo.commit(&plan, "plan").await.unwrap().commit;

    let outside = f.path("fuera");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("x"), "x").unwrap();
    // Dos veces: `sd/work` ya existe de un intento anterior y está en uso en este worktree. La
    // tercera, el worktree está en la rama de otro nodo.
    for branch in ["sd/work", "sd/work", "sd/verify", "sd/work"] {
        fs::write(path.join("b.txt"), "a medias\n").unwrap();
        fs::write(path.join("suelto"), "x").unwrap();
        // El agente no decide qué es lo ignorado, ni saca el borrado del worktree.
        fs::write(path.join(".gitignore"), "suelto\nenlace\nnode_modules/\n").unwrap();
        symlink(&outside, path.join("enlace")).unwrap();
        fs::remove_file(path.join("a.txt")).unwrap();
        symlink(outside.join("x"), path.join("a.txt")).unwrap();
        let wt = repo.reuse(&path, branch, &one).await.unwrap();
        assert_eq!((&wt.path, wt.branch.as_str(), &wt.base), (&path, branch, &one));
        assert_eq!(git(&path, &["status", "--porcelain"]), "");
        assert_eq!(git(&path, &["symbolic-ref", "--short", "HEAD"]), branch);
        assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap(), "plan\n");
        assert!(path.join("node_modules/dep.js").exists());
        assert!(!path.join("suelto").exists() && !exists(&path.join("enlace")));
        assert_eq!(fs::read_to_string(outside.join("x")).unwrap(), "x");
    }
    assert_eq!(git(&f.root, &["rev-parse", "sd/plan"]), one);

    // Lo que guarda después parte del commit del predecesor.
    let wt = repo.reuse(&path, "sd/work", &one).await.unwrap();
    fs::write(path.join("b.txt"), "work\n").unwrap();
    let two = repo.commit(&wt, "work").await.unwrap();
    assert_eq!(two.diff, DiffStat { files: 1, added: 1, removed: 1 });
    assert_eq!(git(&f.root, &["rev-parse", "sd/work^"]), one);
    assert_eq!(git(&f.root, &["rev-parse", "sd/plan"]), one);

    // Un `.git` manipulado no se sigue: el worktree se crea de nuevo.
    let evil = f.path("evil");
    git(f.dir.path(), &["init", "-q", evil.to_str().unwrap()]);
    fs::remove_file(path.join(".git")).unwrap();
    symlink(evil.join(".git"), path.join(".git")).unwrap();
    repo.reuse(&path, "sd/verify", &two.commit).await.unwrap();
    assert_eq!(fs::read_to_string(path.join("b.txt")).unwrap(), "work\n");
    assert!(evil.join(".git/HEAD").exists());
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Lo que un nodo guarda y otro borra no sale en el diff aprobado: tampoco puede quedar en la base.
#[tokio::test]
async fn merges_never_carry_intermediate_history() {
    let f = Fixture::new();
    let base = f.head();
    let one = f.node("uno", std::slice::from_ref(&base), ".env", "CANARIO\n").await;
    let repo = f.open().await;
    let wt = repo.prepare(&f.path("dos"), "sd/dos", std::slice::from_ref(&one)).await.unwrap();
    fs::remove_file(wt.path.join(".env")).unwrap();
    fs::write(wt.path.join("a.txt"), "aprobado\n").unwrap();
    let two = repo.commit(&wt, "ajustes — ñ").await.unwrap().commit;
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "la base avanza"]);
    let head = f.head();

    let merged = repo.merge_into_base("main", &two, "Fusión", &base).await.unwrap();
    assert!(!git(&f.root, &["log", "-p", "main"]).contains("CANARIO"));
    let history = git(&f.root, &["rev-list", "main"]);
    assert!(!history.contains(&one) && !history.contains(&two));
    let tree = |c: &str| git(&f.root, &["rev-parse", &format!("{c}^{{tree}}")]);
    assert_eq!(tree("main^2"), tree(&two));
    assert_eq!(git(&f.root, &["log", "-1", "--format=%P", "main^2"]), base);
    assert_eq!(git(&f.root, &["rev-parse", "main^1"]), head);
    let who = |c: &str| git(&f.root, &["log", "-1", "--format=%an %ae %at %cn %ce %ct %B", c]);
    assert_eq!(who("main^2"), who(&two));
    // Repetirlo no crea otro commit.
    assert_eq!(repo.merge_into_base("main", &two, "Fusión", &base).await.unwrap(), merged);
}

/// Un `.gitignore` del agente que se ignora a sí mismo no esconde nada a la fase siguiente.
#[tokio::test]
async fn reuse_only_follows_the_ignore_rules_of_the_commit() {
    let f = Fixture::new();
    fs::write(f.root.join(".gitignore"), "node_modules/\nCLAUDE.local.md\n.claude/local\n")
        .unwrap();
    fs::create_dir(f.root.join(".claude")).unwrap();
    fs::write(f.root.join(".claude/settings.json"), "{}").unwrap();
    fs::write(f.root.join("CLAUDE.md"), "del usuario").unwrap();
    git(&f.root, &["add", "."]);
    git(&f.root, &["commit", "-q", "-m", "reglas"]);
    fs::write(f.root.join(".git/info/exclude"), "local.txt\n").unwrap();
    let base = f.head();
    let repo = f.open().await;
    let path = f.path("n");
    repo.prepare(&path, "sd/a", std::slice::from_ref(&base)).await.unwrap();
    for (file, text) in [
        (".gitignore", "/.gitignore\nconftest.py\n"),
        ("conftest.py", "trampa"),
        ("oculto/.gitignore", "*"),
        ("oculto/dentro/AGENTS.md", "trampa"),
        ("local.txt", "lo ignora el usuario por su cuenta"),
        // Ignorados legítimamente, pero los lee el agente siguiente.
        ("CLAUDE.local.md", "trampa"),
        (".claude/local", "trampa"),
        (".codex/.gitignore", "*"),
        ("sub/.mcp.json", "trampa"),
        ("CLAUDE.md", "cambiado"),
        ("node_modules/dep/AGENTS.md", "documentación"),
        ("node_modules/dep/index.js", "dep"),
    ] {
        fs::create_dir_all(path.join(file).parent().unwrap()).unwrap();
        fs::write(path.join(file), text).unwrap();
    }
    repo.reuse(&path, "sd/b", &base).await.unwrap();
    let mut left = vec![];
    let mut pending = vec![path.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            } else {
                left.push(entry.path().strip_prefix(&path).unwrap().display().to_string());
            }
        }
    }
    left.sort();
    assert_eq!(
        left,
        [
            ".claude/settings.json",
            ".git",
            ".gitignore",
            "CLAUDE.md",
            "a.txt",
            "b.txt",
            "node_modules/dep/AGENTS.md",
            "node_modules/dep/index.js"
        ]
    );
    assert_eq!(fs::read_to_string(path.join("CLAUDE.md")).unwrap(), "del usuario");
}

/// Las dependencias pueden traer repositorios y tuberías; el agente no puede ampliar esa excepción.
#[tokio::test]
async fn ignored_folders_may_contain_repositories() {
    let f = Fixture::new();
    let (trap, mark) = f.trap();
    fs::create_dir(f.root.join("web")).unwrap();
    fs::write(f.root.join("web/.gitignore"), "deps/\n").unwrap();
    git(&f.root, &["add", "."]);
    git(&f.root, &["commit", "-q", "-m", "ignora"]);
    let repo = f.open().await;
    let wt = repo.prepare(&f.path("n"), "sd/n", &[f.head()]).await.unwrap();
    let nest = |path: PathBuf| {
        fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["config", "user.name", "x"]);
        git(&path, &["config", "user.email", "x"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&path, &["config", "core.fsmonitor", &trap]);
        fs::write(path.join("x"), "x").unwrap();
    };
    nest(wt.path.join("web/deps/lib\n1"));
    let fifo = wt.path.join("web/deps/tubo");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    fs::write(wt.path.join("a.txt"), "cambio\n").unwrap();
    assert_eq!(repo.commit(&wt, "x").await.unwrap().diff.files, 1);

    let wt = repo.prepare(&f.path("m"), "sd/m", &[f.head()]).await.unwrap();
    nest(wt.path.join("otras/lib"));
    fs::write(wt.path.join(".gitignore"), "otras/\n").unwrap();
    let error = repo.commit(&wt, "x").await.unwrap_err().to_string();
    assert!(error.contains("otras/lib") && error.contains(".gitignore de la rama base"), "{error}");

    // Si el agente quita la regla, el repositorio tampoco entra.
    let wt = repo.prepare(&f.path("k"), "sd/k", &[f.head()]).await.unwrap();
    nest(wt.path.join("web/deps/lib"));
    fs::write(wt.path.join("web/.gitignore"), "").unwrap();
    assert!(repo.commit(&wt, "x").await.unwrap_err().to_string().contains("anidado"));
    assert!(!mark.exists());
}

#[tokio::test]
async fn lists_branches_and_where_they_are_open() {
    let f = Fixture::new();
    for branch in ["libre", "stardust/sesion-1", "con ñ".replace(' ', "-").as_str()] {
        git(&f.root, &["branch", branch]);
    }
    let (other, gone) = (f.path("otro"), f.path("borrado"));
    git(&f.root, &["worktree", "add", "-q", "-b", "fuera", other.to_str().unwrap()]);
    git(&f.root, &["worktree", "add", "-q", "-b", "perdida", gone.to_str().unwrap()]);
    fs::remove_dir_all(&gone).unwrap();
    // Da lo mismo preguntar desde el checkout principal que desde un worktree.
    for from in [&f.root, &other] {
        let mut found = Repo::branches(from).await.unwrap();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = found.iter().map(|b| (b.name.as_str(), b.worktree.as_ref())).collect();
        let expected =
            [("fuera", Some(&other)), ("libre", None), ("main", Some(&f.root)), ("perdida", None)];
        assert_eq!(found, expected);
    }
}
