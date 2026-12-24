//! GitHub mediante `gh` y `git push`, fuera del sandbox y con la sesión del usuario.
//!
//! El texto de issues y agentes no es de confianza: nunca va en los argumentos y sale sin
//! menciones ni órdenes de cierre activas.

use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use tokio::{process::Command, time::timeout};

use crate::{git, text};

const MAX_TITLE: usize = 250;
/// GitHub admite 65536 caracteres.
const MAX_BODY: usize = 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub title: String,
    pub body: String,
    pub url: String,
}

pub struct PullRequest<'a> {
    /// El commit aprobado. Se publica su árbol exacto en un solo commit, sin la historia intermedia.
    pub commit: &'a str,
    /// Rama nueva en el remoto; nunca la base.
    pub branch: &'a str,
    pub base: &'a str,
    /// Commit de la base del que partió el workflow. Debe estar ya en GitHub: si no, el pull
    /// request publicaría también commits del usuario que nadie ha aprobado.
    pub expected_base: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

/// Lee una issue del repositorio de `origin`. El texto no es de confianza.
pub async fn read_issue(repo: &Path, number: u64) -> Result<Issue> {
    read_issue_with(Path::new("gh"), repo, number).await
}

/// Como [`read_issue`], con el `gh` indicado.
pub async fn read_issue_with(gh: &Path, repo: &Path, number: u64) -> Result<Issue> {
    let origin = Origin::of(gh, repo).await?;
    let issue = origin.api("GET", &format!("issues/{number}"), None).await?;
    ensure!(issue["pull_request"].is_null(), "#{number} es un pull request, no una issue");
    let url = origin.checked_url(&issue["html_url"], &format!("issues/{number}"))?;
    let field = |key: &str| issue[key].as_str().unwrap_or_default();
    Ok(Issue {
        title: text::one_line(field("title"), MAX_TITLE),
        body: text::truncate(text::reveal(&field("body").replace("\r\n", "\n")), MAX_BODY),
        url,
    })
}

/// Sube el commit y abre un pull request en borrador. Devuelve su URL. Repetirla tras un fallo a
/// medias termina el trabajo en vez de duplicarlo.
pub async fn open_pull_request(repo: &Path, request: PullRequest<'_>) -> Result<String> {
    open_pull_request_with(Path::new("gh"), repo, request).await
}

/// Como [`open_pull_request`], con el `gh` indicado.
pub async fn open_pull_request_with(
    gh: &Path,
    repo: &Path,
    request: PullRequest<'_>,
) -> Result<String> {
    let PullRequest { commit, branch, base, expected_base, title, body } = request;
    for name in [commit, branch, base, expected_base] {
        git::check_name(name)?;
    }
    ensure!(!branch.eq_ignore_ascii_case(base), "la rama del pull request no puede ser la base");
    let title = neutralize(&text::one_line(title, MAX_TITLE));
    ensure!(!title.is_empty(), "el pull request necesita un título");
    let origin = Origin::of(gh, repo).await?;
    let commit = origin.commit(commit).await?;
    let expected = origin.commit(expected_base).await?;

    let head = origin
        .remote_branch(base)
        .await?
        .with_context(|| format!("la rama {base} no existe en GitHub"))?;
    // Trae la base remota para compararla, sin tocar ninguna rama local.
    let refspec = format!("refs/heads/{base}");
    let fetch = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-auto-maintenance"];
    let mut args = fetch.to_vec();
    args.extend(["--recurse-submodules=no", "--", &origin.remote, &refspec]);
    origin.git(&args, "leer la rama base de GitHub").await?;
    ensure!(
        origin.is_ancestor(&expected, &head).await?,
        "la rama {base} de GitHub no contiene el commit del que partió el workflow: súbelo antes o \
         empieza de nuevo desde lo publicado"
    );
    ensure!(
        origin.is_ancestor(&expected, &commit).await?,
        "el commit no parte de la base del workflow"
    );
    let commit = git::squash(&origin.common, &commit, &expected).await?;

    match origin.remote_branch(branch).await? {
        // Un intento anterior llegó hasta aquí.
        Some(tip) if tip == commit => {}
        Some(_) => bail!("la rama {branch} ya existe en GitHub con otro contenido"),
        None => {
            let refspec = format!("{commit}:refs/heads/{branch}");
            let args = [
                "push",
                "--quiet",
                "--no-verify",
                "--no-follow-tags",
                "--no-signed",
                "--recurse-submodules=no",
                "--",
                &origin.remote,
                &refspec,
            ];
            origin.git(&args, "subir la rama a GitHub").await?;
        }
    }

    let query = format!("pulls?state=open&per_page=100&head={}:{branch}", origin.owner);
    let open = origin.api("GET", &query, None).await?;
    let existing = open.as_array().into_iter().flatten().find(|pr| {
        pr["head"]["ref"] == branch && pr["head"]["sha"] == *commit && pr["base"]["ref"] == base
    });
    let pull = match existing {
        Some(pull) => pull.clone(),
        None => {
            let body = text::truncate(neutralize_markdown(&text::reveal(body)), MAX_BODY);
            let new = json!({ "title": title, "body": body, "head": branch, "base": base,
                "draft": true, "maintainer_can_modify": false });
            origin.api("POST", "pulls", Some(&new)).await?
        }
    };
    let number = pull["number"].as_u64().context("GitHub no devolvió el número")?;
    origin.checked_url(&pull["html_url"], &format!("pull/{number}"))
}

/// Como [`neutralize`], para texto que GitHub interpreta como Markdown: además escapa las entidades
/// HTML, que podrían esconder un `@` o un `#`. Las ya escapadas quedan igual, así que se puede
/// aplicar dos veces.
fn neutralize_markdown(text: &str) -> String {
    static ENTITY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("&(#[0-9]|#[xX][0-9A-Fa-f]|[A-Za-z][A-Za-z0-9]*;)").unwrap());
    let escaped = ENTITY.replace_all(text, |found: &regex::Captures| {
        // Estas se convierten una sola vez, y en un carácter inofensivo.
        if ["amp;", "lt;", "gt;", "quot;"].contains(&&found[1]) {
            found[0].to_owned()
        } else {
            format!("&amp;{}", &found[1])
        }
    });
    neutralize(&escaped)
}

/// Desactiva menciones y «Closes #1» con un espacio de ancho cero, sin cambiar lo que se lee.
fn neutralize(text: &str) -> String {
    static MENTION: LazyLock<Regex> = LazyLock::new(|| Regex::new("@([[:alnum:]])").unwrap());
    static CLOSING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(c)(lose[sd]?)\b|\b(f)(ix(?:e[sd])?)\b|\b(r)(esolve[sd]?)\b").unwrap()
    });
    let text = MENTION.replace_all(text, "@\u{200b}$1");
    let lines: Vec<&str> = text.split('\n').collect();
    // Solo cuenta si hay algo que cerrar; el resto de la prosa queda igual. En Markdown, `\#` es `#`.
    let refers = |line: &str| {
        let plain = line.replace('\\', "").to_lowercase();
        ["#", "gh-", "github.com"].iter().any(|s| plain.contains(s))
    };
    let near: Vec<bool> = lines.iter().map(|line| refers(line)).collect();
    let line = |(i, line): (usize, &&str)| {
        if near[i] || near.get(i + 1) == Some(&true) {
            CLOSING.replace_all(line, "$1$3$5\u{200b}$2$4$6").into_owned()
        } else {
            (*line).to_owned()
        }
    };
    lines.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
}

/// Repositorio de GitHub al que apunta `origin`.
struct Origin {
    gh: PathBuf,
    /// Directorio git del repositorio local.
    common: PathBuf,
    remote: String,
    owner: String,
    name: String,
}

impl Origin {
    async fn of(gh: &Path, repo: &Path) -> Result<Self> {
        let common = git::common_dir(repo).await?;
        let mut cmd = git::command();
        cmd.arg("--git-dir").arg(&common).args(["config", "--get", "remote.origin.url"]);
        let url = git::output(&mut cmd)
            .await?
            .ok("leer `origin`")
            .context("el repositorio no tiene un remoto `origin`")?;
        // La URL puede llevar un token: nunca se cita.
        let (remote, owner, name) =
            parse_url(&url).context("`origin` no es un repositorio de github.com")?;
        Ok(Self { gh: gh.into(), common, remote, owner, name })
    }

    async fn run(&self, args: &[&str]) -> Result<git::Output> {
        let mut cmd = git::command();
        // Además de las credenciales del usuario, sirve la sesión de `gh`.
        let helper = "credential.https://github.com.helper=!gh auth git-credential";
        cmd.args(["-c", helper, "-c", "push.pushOption=", "--git-dir"]).arg(&self.common);
        cmd.args(args).current_dir("/");
        git::output(&mut cmd).await
    }

    async fn git(&self, args: &[&str], action: &str) -> Result<String> {
        self.run(args).await?.ok(action)
    }

    async fn commit(&self, name: &str) -> Result<String> {
        let name = format!("{name}^{{commit}}");
        self.git(&["rev-parse", "--verify", "--end-of-options", &name], "leer el commit").await
    }

    async fn is_ancestor(&self, a: &str, b: &str) -> Result<bool> {
        let out = self.run(&["merge-base", "--is-ancestor", a, b]).await?;
        match out.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => out.ok("comparar los commits").map(|_| false),
        }
    }

    async fn remote_branch(&self, branch: &str) -> Result<Option<String>> {
        let full = format!("refs/heads/{branch}");
        let args = ["ls-remote", "--quiet", "--", &self.remote, &full];
        let list = self.git(&args, "consultar GitHub").await?;
        // El patrón también encaja con otras ramas que acaban igual.
        Ok(list.lines().find_map(|line| {
            let (commit, name) = line.split_once('\t')?;
            (name == full).then(|| commit.to_owned())
        }))
    }

    async fn api(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let mut cmd = Command::new(&self.gh);
        cmd.args(["api", "--hostname=github.com", "--method", method]);
        cmd.arg(format!("repos/{}/{}/{path}", self.owner, self.name));
        if body.is_some() {
            cmd.arg("--input=-");
        }
        cmd.current_dir("/").kill_on_drop(true);
        cmd.env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1");
        cmd.env_remove("GH_DEBUG").env_remove("DEBUG");
        let input = body.map(Value::to_string).unwrap_or_default();
        let out = timeout(Duration::from_secs(60), git::feed(&mut cmd, input.as_bytes()))
            .await
            .context("GitHub no responde")?
            .context("no se pudo ejecutar `gh`: instala GitHub CLI y ejecuta `gh auth login`")?;
        if out.code != Some(0) {
            // El detalle útil («Draft pull requests are not supported»…) viene en el cuerpo.
            let detail = format!("{}\n{}", out.stderr.trim(), out.stdout.trim());
            bail!("GitHub rechazó la petición: {}", text::truncate(text::clean(&detail), 1000));
        }
        serde_json::from_str(&out.stdout).context("respuesta de `gh` no válida")
    }

    /// La interfaz abrirá esta dirección, así que solo vale la esperada. Si el repositorio cambió
    /// de nombre, GitHub responde con el nuevo.
    fn checked_url(&self, url: &Value, end: &str) -> Result<String> {
        let url = url.as_str().unwrap_or_default();
        let valid = url.strip_prefix("https://github.com/").is_some_and(|rest| {
            let mut parts = rest.splitn(3, '/');
            let (owner, name) = (parts.next(), parts.next());
            owner.is_some_and(valid_part)
                && name.is_some_and(valid_part)
                && parts.next() == Some(end)
        });
        ensure!(valid, "GitHub devolvió una dirección inesperada");
        Ok(url.into())
    }
}

fn valid_part(part: &str) -> bool {
    (1..=100).contains(&part.len())
        && !part.starts_with(['-', '.'])
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// URL limpia (sin usuario ni token), dueño y nombre.
fn parse_url(url: &str) -> Option<(String, String, String)> {
    let https = url.strip_prefix("https://").map(|rest| {
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        (host.eq_ignore_ascii_case("github.com")).then_some(path)
    });
    let ssh = || {
        ["git@github.com:", "ssh://git@github.com/", "ssh://git@github.com:22/"]
            .iter()
            .find_map(|prefix| url.strip_prefix(prefix))
    };
    let (path, prefix) = match https {
        Some(path) => (path?, "https://github.com/"),
        None => (ssh()?, "git@github.com:"),
    };
    let path = path.trim_end_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    (valid_part(owner) && valid_part(name))
        .then(|| (format!("{prefix}{owner}/{name}.git"), owner.into(), name.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_github_is_accepted() {
        let https = "https://github.com/ana/x.git";
        for (url, clean) in [
            ("https://github.com/ana/x", https),
            ("https://ana:TOKEN@github.com/ana/x.git", https),
            ("git@github.com:ana/x.git", "git@github.com:ana/x.git"),
            ("ssh://git@github.com/ana/x", "git@github.com:ana/x.git"),
        ] {
            assert_eq!(parse_url(url).unwrap(), (clean.into(), "ana".into(), "x".into()));
        }
        for url in [
            "https://gitlab.com/ana/x",
            "https://github.com@malo.com/ana/x",
            "https://github.com.malo.com/ana/x",
            "http://github.com/ana/x",
            "https://github.com/ana",
            "https://github.com/ana/x/y",
            "https://github.com/ana/../x",
            "https://github.com/ana/-x",
            "https://github.com/ana/x?y",
            "ext::sh -c touch% x",
            "/tmp/x",
            "",
        ] {
            assert!(parse_url(url).is_none(), "{url}");
        }
    }

    #[test]
    fn mentions_and_closing_words_are_inert() {
        let z = '\u{200b}';
        assert_eq!(neutralize("hola @ana y a@b.c"), format!("hola @{z}ana y a@{z}b.c"));
        assert_eq!(neutralize("Closes #1, FIXED: o/r#2"), format!("C{z}loses #1, F{z}IXED: o/r#2"));
        assert_eq!(neutralize("resolve GH-3"), format!("r{z}esolve GH-3"));
        assert_eq!(neutralize("Fixes\n\\#1"), format!("F{z}ixes\n\\#1"));
        assert_eq!(neutralize("fixes the bug\n\n#1 enclosed"), "fixes the bug\n\n#1 enclosed");

        let hidden = "&#x40;ana &#64ana &commat;ana\nfixes &num;5 a && b &lt;x&gt;";
        let safe = "&amp;#x40;ana &amp;#64ana &amp;commat;ana\nfixes &amp;num;5 a && b &lt;x&gt;";
        assert_eq!(neutralize_markdown(hidden), safe);
        assert_eq!(neutralize_markdown(safe), safe);
        assert_eq!(neutralize_markdown("&self &#x &#; ?a=1&b=2"), "&self &#x &#; ?a=1&b=2");
    }
}
