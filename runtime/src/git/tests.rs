use std::{fs, process::Command};

use super::*;
use crate::problem::explain;

struct Sample {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

fn slashes(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn raw(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("git");
    for key in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"] {
        cmd.env(key, dir.join("no-such-config"));
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0").args(args).current_dir(dir).output().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = raw(dir, args);
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Sample {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = files::real(dir.path()).unwrap();
        let root = base.join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        for (key, value) in [("user.name", "Ana"), ("user.email", "ana@example.com")] {
            git(&root, &["config", key, value]);
        }
        git(&root, &["config", "core.autocrlf", "false"]);
        fs::create_dir(root.join("dir")).unwrap();
        for name in ["a.txt", "dir/b.txt"] {
            fs::write(root.join(name), "uno\n").unwrap();
        }
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "inicio"]);
        Self { _dir: dir, base, root }
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "main"])
    }

    async fn open(&self) -> Repo {
        Repo::open_as(&self.root, "main", false).await.unwrap()
    }

    async fn worktree(&self, name: &str) -> Worktree {
        let path = self.base.join("arboles").join(name);
        self.open().await.prepare(&path, &format!("sd/{name}"), &[self.head()]).await.unwrap()
    }

    fn mark(&self) -> PathBuf {
        self.base.join("EJECUTADO")
    }

    fn trap(&self) -> String {
        format!("echo x >> '{}'; cat", slashes(&self.mark()))
    }

    fn hook(&self, folder: &Path) {
        fs::create_dir_all(folder).unwrap();
        for name in ["post-checkout", "pre-commit", "post-index-change", "reference-transaction"] {
            let path = folder.join(name);
            fs::write(&path, format!("#!/bin/sh\n{}\n", self.trap())).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    fn springs(&self, dir: &Path, args: &[&str]) {
        raw(dir, args);
        assert!(self.mark().exists(), "git {args:?} no ejecuta la trampa de muestra");
        fs::remove_file(self.mark()).unwrap();
    }

    async fn uses_everything(&self, name: &str) {
        let worktree = self.worktree(name).await;
        let repo = self.open().await;
        fs::write(worktree.path.join("a.txt"), "dos\n").unwrap();
        fs::write(worktree.path.join("nuevo.txt"), "nuevo\n").unwrap();
        let done = repo.commit(&worktree, "cambios").await.unwrap();
        assert_eq!(done.diff.files, 2);
        let (diff, _) = repo.diff(&worktree.base, &done.commit, 1 << 20).await.unwrap();
        assert!(diff.contains("+nuevo"), "{diff}");
        let again =
            repo.reuse(&worktree.path, &format!("sd/{name}-2"), &self.head()).await.unwrap();
        assert_eq!(fs::read_to_string(again.path.join("a.txt")).unwrap(), "uno\n");
        fs::write(self.root.join("a.txt"), "mío\n").unwrap();
        let seen = Repo::look_as(&self.root, false).await.unwrap();
        assert!(seen.diff.files >= 1);
        fs::write(self.root.join("a.txt"), "uno\n").unwrap();
        repo.remove(&again.path, &format!("sd/{name}-2")).await.unwrap();
        assert!(!self.mark().exists(), "git ha ejecutado algo del repositorio");
    }
}

#[tokio::test]
async fn filters_of_the_attributes_never_run() {
    let s = Sample::new();
    for key in ["clean", "smudge"] {
        git(&s.root, &["config", &format!("filter.malo.{key}"), &s.trap()]);
    }
    git(&s.root, &["config", "filter.malo.required", "true"]);
    fs::write(s.root.join(".gitattributes"), "* filter=malo\n").unwrap();
    s.springs(&s.root, &["add", ".gitattributes"]);
    git(&s.root, &["commit", "-qm", "atributos"]);
    let _ = fs::remove_file(s.mark());
    s.uses_everything("arbol").await;

    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), "* filter=malo\n").unwrap();
    fs::write(s.root.join("a.txt"), "dos\n").unwrap();
    s.springs(&s.root, &["add", "a.txt"]);
    fs::write(s.root.join("a.txt"), "uno\n").unwrap();
    raw(&s.root, &["reset", "-q", "--hard"]);
    let _ = fs::remove_file(s.mark());
    s.uses_everything("info").await;
}

#[tokio::test]
async fn long_running_filters_never_run() {
    let s = Sample::new();
    git(&s.root, &["config", "filter.malo.process", &s.trap()]);
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), "* filter=malo\n").unwrap();
    fs::write(s.root.join("a.txt"), "dos\n").unwrap();
    s.springs(&s.root, &["add", "a.txt"]);
    git(&s.root, &["-c", "filter.malo.process=", "reset", "-q", "--hard"]);
    let _ = fs::remove_file(s.mark());
    s.uses_everything("proceso").await;
}

#[tokio::test]
async fn hooks_never_run() {
    let s = Sample::new();
    s.hook(&s.root.join(".git/hooks"));
    s.springs(&s.root, &["branch", "prueba"]);
    s.uses_everything("propios").await;
    let other = s.base.join("ganchos");
    s.hook(&other);
    git(&s.root, &["config", "core.hooksPath", &slashes(&other)]);
    s.springs(&s.root, &["branch", "-D", "prueba"]);
    s.uses_everything("ajenos").await;
}

#[tokio::test]
async fn hooks_of_the_settings_are_switched_off() {
    let s = Sample::new();
    git(&s.root, &["config", "hook.malo.command", &s.trap()]);
    git(&s.root, &["config", "hook.malo.event", "reference-transaction"]);
    let repo = s.open().await;
    assert!(repo.guard.contains(&("hook.malo.enabled".into(), "false".into())));
    raw(&s.root, &["branch", "prueba"]);
    let _ = fs::remove_file(s.mark());
    s.uses_everything("ajustes").await;
}

#[tokio::test]
async fn the_monitor_of_the_files_never_runs() {
    let s = Sample::new();
    git(&s.root, &["config", "core.fsmonitor", &s.trap()]);
    s.springs(&s.root, &["status"]);
    s.uses_everything("monitor").await;
}

#[tokio::test]
async fn programs_that_show_changes_never_run() {
    let s = Sample::new();
    for key in ["textconv", "command"] {
        git(&s.root, &["config", &format!("diff.malo.{key}"), &s.trap()]);
    }
    git(&s.root, &["config", "diff.external", &s.trap()]);
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), "* diff=malo\n").unwrap();
    fs::write(s.root.join("a.txt"), "dos\n").unwrap();
    s.springs(&s.root, &["diff"]);
    fs::write(s.root.join("a.txt"), "uno\n").unwrap();
    s.uses_everything("cambios").await;
}

#[tokio::test]
async fn the_settings_of_a_worktree_run_nothing() {
    let s = Sample::new();
    let worktree = s.worktree("n").await;
    git(&s.root, &["config", "extensions.worktreeConfig", "true"]);
    for (key, value) in [
        ("filter.malo.clean", s.trap()),
        ("filter.malo.smudge", s.trap()),
        ("core.fsmonitor", s.trap()),
        ("core.hooksPath", slashes(&s.base.join("ganchos"))),
    ] {
        git(&worktree.path, &["config", "--worktree", key, &value]);
    }
    s.hook(&s.base.join("ganchos"));
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), "* filter=malo\n").unwrap();
    s.springs(&worktree.path, &["status"]);
    let repo = s.open().await;
    fs::write(worktree.path.join("a.txt"), "dos\n").unwrap();
    assert_eq!(repo.commit(&worktree, "x").await.unwrap().diff.files, 1);
    repo.reuse(&worktree.path, "sd/otra", &s.head()).await.unwrap();
    assert!(!s.mark().exists());
}

#[tokio::test]
async fn a_merge_runs_no_driver_and_shows_no_signature() {
    let s = Sample::new();
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), "* merge=malo\n").unwrap();
    git(&s.root, &["config", "merge.malo.driver", &s.trap()]);
    git(&s.root, &["config", "merge.default", "malo"]);
    let change = |branch: &str, text: &str| {
        git(&s.root, &["switch", "-q", "-C", branch, "main"]);
        fs::write(s.root.join("a.txt"), text).unwrap();
        git(&s.root, &["commit", "-qam", branch]);
        git(&s.root, &["rev-parse", branch])
    };
    let (one, two) = (change("una", "una\nuno\n"), change("otra", "uno\notra\n"));
    git(&s.root, &["switch", "-q", "main"]);
    s.springs(&s.root, &["merge-tree", "--write-tree", &one, &two]);
    let repo = s.open().await;
    let merged = repo.merge_commits(&one, &two, "junta").await;
    assert!(merged.is_err());
    assert!(!s.mark().exists());

    let signature = s.base.join("firma.cmd");
    let script = match cfg!(windows) {
        true => format!("@echo x>>\"{}\"\r\n", s.mark().display()),
        false => format!("#!/bin/sh\n{}\n", s.trap()),
    };
    fs::write(&signature, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&signature, fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(&s.root, &["config", "gpg.program", &slashes(&signature)]);
    git(&s.root, &["config", "log.showSignature", "true"]);
    let plain = git(&s.root, &["cat-file", "commit", &one]);
    let (head, message) = plain.split_once("\n\n").unwrap();
    let signed = format!(
        "{head}\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n AAAA\n -----END PGP SIGNATURE-----\n\n{message}\n"
    );
    let file = s.base.join("firmado");
    fs::write(&file, signed).unwrap();
    let signed = git(&s.root, &["hash-object", "-t", "commit", "-w", &slashes(&file)]);
    s.springs(&s.root, &["show", "-s", &signed]);
    squash(&repo.common, &signed, &s.head()).await.unwrap();
    assert!(!s.mark().exists());
}

#[tokio::test]
async fn missing_objects_are_not_fetched_with_a_program_of_the_settings() {
    let s = Sample::new();
    let blob = git(&s.root, &["rev-parse", "main:a.txt"]);
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origen"),
        ("remote.origen.promisor", "true"),
        ("remote.origen.partialclonefilter", "blob:none"),
        ("remote.origen.url", slashes(&s.root).as_str()),
        ("remote.origen.uploadpack", s.trap().as_str()),
    ] {
        git(&s.root, &["config", key, value]);
    }
    let object = s.root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    fs::rename(&object, s.base.join("objeto")).unwrap();
    s.springs(&s.root, &["cat-file", "-p", &blob]);
    let repo = s.open().await;
    let path = s.base.join("arboles/n");
    assert!(repo.prepare(&path, "sd/n", &[s.head()]).await.is_err());
    assert!(!s.mark().exists());
}

#[tokio::test]
async fn submodules_and_nested_repositories_never_run_their_own_settings() {
    let s = Sample::new();
    let nest = |path: &Path| {
        fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]);
        let who = ["-c", "user.name=x", "-c", "user.email=x"];
        git(path, &[&who[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat());
        git(path, &["config", "core.fsmonitor", &s.trap()]);
        git(path, &["rev-parse", "HEAD"])
    };
    let inner = nest(&s.root.join("sub"));
    let link = format!("160000,{inner},sub");
    git(&s.root, &["update-index", "--add", "--cacheinfo", &link]);
    git(&s.root, &["commit", "-qm", "submódulo"]);
    fs::write(s.root.join("sub/x"), "x").unwrap();
    s.springs(&s.root, &["status"]);
    fs::write(s.root.join("a.txt"), "dos\n").unwrap();
    nest(&s.root.join("otro"));
    let seen = Repo::look_as(&s.root, false).await.unwrap();
    assert_eq!(seen.diff.files, 1);

    let repo = s.open().await;
    let worktree = s.worktree("n").await;
    let moved = nest(&worktree.path.join("sub"));
    assert_eq!(moved.len(), inner.len());
    git(
        &worktree.path.join("sub"),
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "user.name=x",
            "-c",
            "user.email=x",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "otro",
        ],
    );
    let _ = fs::remove_file(s.mark());
    assert!(repo.commit(&worktree, "x").await.is_err());
    let worktree = repo.reuse(&worktree.path, "sd/otra", &s.head()).await.unwrap();
    nest(&worktree.path.join("dentro"));
    let _ = fs::remove_file(s.mark());
    let error = repo.commit(&worktree, "x").await.unwrap_err();
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    assert!(explain(&error).contains("anidado") || explain(&error).contains("dentro"));
    assert!(!s.mark().exists());
}

#[tokio::test]
async fn an_index_that_points_outside_is_refused() {
    let s = Sample::new();
    let worktree = s.worktree("n").await;
    let outside = s.base.join("arboles/c");
    fs::write(&outside, "de otra persona\n").unwrap();
    fs::create_dir_all(worktree.path.join("zz")).unwrap();
    fs::write(worktree.path.join("zz/c"), "x\n").unwrap();
    git(&worktree.path, &["add", "zz/c"]);
    let repo = s.open().await;
    let git_dir = git_dir_of(&repo.common, &worktree.path).unwrap().unwrap();
    let index = fs::read(git_dir.join("index")).unwrap();
    let at = index.windows(4).position(|part| part == b"zz/c").unwrap();
    let mut forged = index;
    forged[at..at + 4].copy_from_slice(b"../c");
    fs::write(git_dir.join("index"), forged).unwrap();
    assert!(repo.commit(&worktree, "x").await.is_err());
    repo.reuse(&worktree.path, "sd/otra", &s.head()).await.unwrap();
    assert_eq!(fs::read_to_string(&outside).unwrap(), "de otra persona\n");
}

#[tokio::test]
async fn a_program_called_git_in_the_folder_is_not_used() {
    let s = Sample::new();
    let worktree = s.worktree("n").await;
    for name in ["git", "git.exe", "git.cmd", "git.bat"] {
        fs::write(worktree.path.join(name), "no es un programa").unwrap();
    }
    let done = s.open().await.commit(&worktree, "x").await.unwrap();
    assert_eq!(done.diff.files, 4);
}

#[tokio::test]
async fn line_endings_follow_the_settings_of_the_user() {
    let s = Sample::new();
    git(&s.root, &["config", "core.autocrlf", "true"]);
    let worktree = s.worktree("n").await;
    let file = worktree.path.join("a.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "uno\r\n");
    fs::write(&file, "uno\r\ndos\r\n").unwrap();
    let repo = s.open().await;
    let done = repo.commit(&worktree, "x").await.unwrap();
    assert_eq!((done.diff.added, done.diff.removed), (1, 0));
    assert_eq!(git(&s.root, &["cat-file", "-p", &format!("{}:a.txt", done.commit)]), "uno\ndos");
}

#[tokio::test]
async fn a_change_of_the_same_size_and_second_is_not_lost() {
    for sandbox in [false, crate::sandbox::ISOLATES] {
        let s = Sample::new();
        let repo = Repo::open_as(&s.root, "main", sandbox).await.unwrap();
        let path = s.base.join("arboles/n");
        let worktree = repo.prepare(&path, "sd/n", &[s.head()]).await.unwrap();
        let file = path.join("a.txt");
        let written = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "dos\n").unwrap();
        fs::File::options().write(true).open(&file).unwrap().set_modified(written).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        let done = repo.commit(&worktree, "x").await.unwrap();
        assert_eq!((done.diff.added, done.diff.removed), (1, 1), "{sandbox}");
    }
}

#[tokio::test]
async fn huge_files_are_refused_and_nothing_is_left_behind() {
    let s = Sample::new();
    let worktree = s.worktree("n").await;
    fs::File::create(worktree.path.join("enorme")).unwrap().set_len(1 << 30).unwrap();
    let repo = s.open().await;
    assert!(repo.commit(&worktree, "x").await.is_err());
    fs::remove_file(worktree.path.join("enorme")).unwrap();
    fs::write(worktree.path.join("a.txt"), "dos\n").unwrap();
    repo.commit(&worktree, "x").await.unwrap();
    let shadow = plain::Shadow::new(&repo, &worktree.base, plain::Rules::Everyones).await.unwrap();
    let folder = shadow.dir();
    shadow.git(&["hash-object", "-w", "--stdin"], b"x").await.unwrap();
    assert!(folder.join("objects").exists());
    drop(shadow);
    assert!(!folder.exists() && !folder.parent().unwrap().parent().unwrap().exists());
}

#[cfg(windows)]
#[tokio::test]
async fn junctions_never_lead_outside_the_folder() {
    use crate::sandbox::create_junction;

    let s = Sample::new();
    let outside = s.base.join("fuera");
    fs::create_dir(&outside).unwrap();
    for name in ["b.txt", "secreto.txt"] {
        fs::write(outside.join(name), "de otra persona\n").unwrap();
    }
    let untouched = || {
        for name in ["b.txt", "secreto.txt"] {
            assert_eq!(fs::read_to_string(outside.join(name)).unwrap(), "de otra persona\n");
        }
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 2);
    };
    let repo = s.open().await;
    let worktree = s.worktree("n").await;
    create_junction(&worktree.path.join("enlace"), &outside).unwrap();
    assert!(repo.commit(&worktree, "x").await.is_err());
    fs::remove_dir(worktree.path.join("enlace")).unwrap();
    fs::remove_dir_all(worktree.path.join("dir")).unwrap();
    create_junction(&worktree.path.join("dir"), &outside).unwrap();
    assert!(repo.commit(&worktree, "x").await.is_err());
    create_junction(&worktree.path.join("otro"), &outside).unwrap();
    let again = repo.reuse(&worktree.path, "sd/otra", &s.head()).await.unwrap();
    untouched();
    assert_eq!(fs::read_to_string(again.path.join("dir/b.txt")).unwrap(), "uno\n");
    assert!(!again.path.join("otro").exists());

    create_junction(&s.root.join("enlace"), &outside).unwrap();
    fs::write(s.root.join("a.txt"), "dos\n").unwrap();
    let seen = Repo::look_as(&s.root, false).await.unwrap();
    assert_eq!(seen.diff.files, 1);
    untouched();
}
