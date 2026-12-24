//! Pull requests e issues con un remoto local y un `gh` falso. Nada contacta con GitHub.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use stardust_runtime::github::{PullRequest, open_pull_request_with, read_issue_with};
use tempfile::TempDir;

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

struct Fixture {
    _dir: TempDir,
    dir: PathBuf,
    root: PathBuf,
    remote: PathBuf,
    gh: PathBuf,
    base: String,
    commit: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let (root, remote, gh) = (dir.join("repo"), dir.join("remoto.git"), dir.join("gh"));
        fs::create_dir(&root).unwrap();
        git(&dir, &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "Ana"]);
        git(&root, &["config", "user.email", "ana@example.com"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "inicio"]);
        git(&root, &["remote", "add", "origin", "https://ana:TOKEN@github.com/ana/x.git"]);
        // El código usa la dirección de GitHub; git la cambia por el remoto local.
        let local = format!("url.{}.insteadOf", remote.display());
        git(&root, &["config", &local, "https://github.com/ana/x.git"]);
        git(&root, &["push", "-q", "https://github.com/ana/x.git", "main"]);
        let base = git(&root, &["rev-parse", "main"]);
        git(&root, &["switch", "-q", "-c", "nodo"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "aprobado"]);
        let commit = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "posterior"]);
        git(&root, &["switch", "-q", "main"]);
        // Un hook del usuario no debe correr.
        let hook = root.join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        Self { _dir: temp, dir, root, remote, gh, base, commit }
    }

    /// `gh` falso: apunta cada llamada y responde con estos ficheros.
    fn gh(&self, list: &str, post: &str) {
        fs::write(self.dir.join("lista"), list).unwrap();
        fs::write(self.dir.join("nuevo"), post).unwrap();
        let script = format!(
            "#!/bin/sh\ncd '{}'\necho \"$@\" >> llamadas\ncase \"$*\" in\n\
             *POST*) cat > cuerpo; cat nuevo; test -s nuevo;;\n*) cat lista;;\nesac\n",
            self.dir.display()
        );
        fs::write(&self.gh, script).unwrap();
        fs::set_permissions(&self.gh, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    async fn open<'a>(
        &'a self,
        change: impl FnOnce(&mut PullRequest<'a>),
    ) -> Result<String, String> {
        let mut request = PullRequest {
            commit: &self.commit,
            branch: "stardust/wf-1",
            base: "main",
            expected_base: &self.base,
            title: "--title de @ana &lt; &#64;",
            // Lo que va tras la segunda línea ya viene escapado por stardustd.
            body: "Closes #1\nx\u{202e}y\n&amp;#x40;ana &lt;b> &num;1",
        };
        change(&mut request);
        open_pull_request_with(&self.gh, &self.root, request).await.map_err(|e| format!("{e:#}"))
    }

    fn remote_refs(&self) -> String {
        git(&self.remote, &["for-each-ref", "--format=%(refname) %(objectname)"])
    }
}

const CREATED: &str = r#"{"number":7,"html_url":"https://github.com/ana/x/pull/7"}"#;

#[tokio::test]
async fn publishes_exactly_the_approved_commit() {
    let f = Fixture::new();
    // Falla a medias: la rama se sube, pero GitHub rechaza el pull request.
    f.gh("[]", "");
    let error = f.open(|_| {}).await.unwrap_err();
    assert!(error.contains("rechazó") && !error.contains("TOKEN"), "{error}");
    let refs = format!("refs/heads/main {}\nrefs/heads/stardust/wf-1 {}", f.base, f.commit);
    assert_eq!(f.remote_refs(), refs);

    f.gh("[]", CREATED);
    assert_eq!(f.open(|_| {}).await.unwrap(), "https://github.com/ana/x/pull/7");
    assert_eq!(f.remote_refs(), refs);
    let sent: serde_json::Value = serde_json::from_str(&f.read("cuerpo")).unwrap();
    assert_eq!(sent["title"], "--title de @\u{200b}ana &lt; &#64;");
    assert_eq!(sent["body"], "C\u{200b}loses #1\nx⟨U+202E⟩y\n&amp;#x40;ana &lt;b> &amp;num;1");
    assert_eq!((&sent["draft"], &sent["head"]), (&true.into(), &"stardust/wf-1".into()));
    assert!(!f.read("llamadas").contains("title de"), "el texto no va en los argumentos");

    // Repetirlo encuentra el que ya existe.
    let existing = format!(
        r#"[{{"number":7,"html_url":"https://github.com/ana/x/pull/7","base":{{"ref":"main"}},
"head":{{"ref":"stardust/wf-1","sha":"{}"}}}}]"#,
        f.commit
    );
    f.gh(&existing, "");
    assert_eq!(f.open(|_| {}).await.unwrap(), "https://github.com/ana/x/pull/7");
    assert_eq!(git(&f.root, &["for-each-ref", "refs/remotes"]), "");
}

/// Un secreto guardado en una fase y borrado en otra no sale en el diff aprobado ni en GitHub.
#[tokio::test]
async fn intermediate_history_is_never_published() {
    let mut f = Fixture::new();
    git(&f.root, &["switch", "-q", "--detach", &f.base]);
    fs::write(f.root.join(".env"), "CANARIO").unwrap();
    git(&f.root, &["add", ".env"]);
    git(&f.root, &["commit", "-q", "-m", "implementar"]);
    git(&f.root, &["rm", "-q", ".env"]);
    fs::write(f.root.join("bueno"), "bueno").unwrap();
    git(&f.root, &["add", "bueno"]);
    // Con fecha antigua: si el commit compactado llevara la actual, repetirlo daría otro distinto.
    let old = "@1000000000 +0200";
    let commit = Command::new("git")
        .args(["-c", "commit.gpgSign=false", "commit", "-q", "-m", "ajustes"])
        .envs([("GIT_AUTHOR_DATE", old), ("GIT_COMMITTER_DATE", old)])
        .current_dir(&f.root)
        .status();
    assert!(commit.unwrap().success());
    f.commit = git(&f.root, &["rev-parse", "HEAD"]);
    git(&f.root, &["switch", "-q", "main"]);

    f.gh("[]", "");
    f.open(|_| {}).await.unwrap_err();
    let refs = f.remote_refs();
    f.gh("[]", CREATED);
    f.open(|_| {}).await.unwrap();
    assert_eq!(f.remote_refs(), refs, "repetirlo sube el mismo commit");

    let show = |dir: &Path, format: &str, commit: &str| {
        git(dir, &["log", "-1", &format!("--format={format}"), commit])
    };
    assert_eq!(show(&f.remote, "%P", "stardust/wf-1"), f.base);
    assert_eq!(show(&f.remote, "%T", "stardust/wf-1"), show(&f.root, "%T", &f.commit));
    let who = "%an %ae %ad %cn %ce %cd %B";
    assert_eq!(show(&f.remote, who, "stardust/wf-1"), show(&f.root, who, &f.commit));
    // Ni siquiera como objeto suelto.
    let secret = git(&f.root, &["rev-parse", &format!("{}^:.env", f.commit)]);
    let objects = ["cat-file", "--batch-all-objects", "--batch-check"];
    assert!(!git(&f.remote, &objects).contains(&secret));
}

#[tokio::test]
async fn refuses_before_publishing() {
    let f = Fixture::new();
    git(&f.root, &["commit", "-q", "--allow-empty", "-m", "privado"]);
    let private = git(&f.root, &["rev-parse", "HEAD"]);
    f.gh("[]", CREATED);
    let before = f.remote_refs();
    assert!(f.open(|r| r.branch = "main").await.is_err());
    assert!(f.open(|r| r.branch = "--force").await.is_err());
    assert!(f.open(|r| r.base = "no-existe").await.is_err());
    assert!(f.open(|r| r.title = " ").await.is_err());

    // El workflow partió de un commit del usuario que no está en GitHub.
    let error = f.open(|r| (r.expected_base, r.commit) = (&private, &private)).await.unwrap_err();
    assert!(error.contains("súbelo antes"), "{error}");
    assert_eq!(f.remote_refs(), before);
    assert_eq!(f.read("llamadas"), "");

    // Una rama remota con otro contenido no se pisa, aunque se pudiera avanzar.
    git(&f.remote, &["update-ref", "refs/heads/stardust/wf-1", &f.base]);
    assert!(f.open(|_| {}).await.unwrap_err().contains("ya existe"));

    // Una dirección que no es de GitHub no se devuelve.
    git(&f.remote, &["update-ref", "-d", "refs/heads/stardust/wf-1"]);
    f.gh("[]", r#"{"number":7,"html_url":"https://malo.com/ana/x/pull/7"}"#);
    assert!(f.open(|_| {}).await.unwrap_err().contains("inesperada"));

    git(&f.root, &["config", "remote.origin.url", "https://ana:TOKEN@gitlab.com/ana/x"]);
    let error = f.open(|_| {}).await.unwrap_err();
    assert!(error.contains("github.com") && !error.contains("TOKEN"), "{error}");
}

#[tokio::test]
async fn reads_issues_as_untrusted_text() {
    let f = Fixture::new();
    let read = async |n| read_issue_with(&f.gh, &f.root, n).await;
    f.gh(
        r#"{"title":"Falla\u001b[2J\nx","body":"uno\r\ndos\u200b","html_url":"https://github.com/ana/x/issues/3"}"#,
        "",
    );
    let issue = read(3).await.unwrap();
    assert_eq!((issue.title.as_str(), issue.body.as_str()), ("Falla", "uno\ndos⟨U+200B⟩"));
    assert_eq!(issue.url, "https://github.com/ana/x/issues/3");
    assert!(f.read("llamadas").contains("--hostname=github.com --method GET repos/ana/x/issues/3"));
    assert!(read(4).await.is_err(), "la dirección es de otra issue");
    f.gh(r#"{"title":"x","pull_request":{},"html_url":"https://github.com/ana/x/issues/3"}"#, "");
    assert!(read(3).await.is_err());
    fs::remove_file(&f.gh).unwrap();
    assert!(format!("{:#}", read(3).await.unwrap_err()).contains("gh auth login"));
}
