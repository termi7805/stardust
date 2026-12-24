//! Un repositorio de GitHub, tal como lo escribe una persona.

/// Solo github.com. Dueño y nombre se validan de forma estricta: acaban en la orden de git y en el
/// nombre de una carpeta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
    /// La persona dio la dirección SSH: se clona con su clave.
    pub ssh: bool,
}

impl GithubRepo {
    /// Admite `dueño/repo`, `https://github.com/dueño/repo(.git)` y `git@github.com:dueño/repo.git`.
    /// El error no cita el texto, que puede llevar un token.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        const HELP: &str = "escribe dueño/repositorio o su dirección de github.com";
        let text = text.trim();
        let (path, ssh) = if let Some(rest) = text.strip_prefix("https://") {
            let (host, path) = rest.split_once('/').ok_or(HELP)?;
            if host.contains('@') {
                return Err("quita el usuario o el token de la dirección: no hacen falta");
            }
            if !host.eq_ignore_ascii_case("github.com") {
                return Err("solo se puede clonar de github.com");
            }
            (path, false)
        } else if let Some(path) = text.strip_prefix("git@github.com:") {
            (path, true)
        } else if text.contains([':', '@']) {
            return Err("solo se puede clonar de github.com, por https o SSH");
        } else {
            (text, false)
        };
        let path = path.strip_suffix('/').unwrap_or(path);
        let (owner, name) = path.split_once('/').ok_or(HELP)?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        if valid_owner(owner) && valid_name(name) {
            Ok(Self { owner: owner.into(), name: name.into(), ssh })
        } else {
            Err(HELP)
        }
    }

    pub fn url(&self) -> String {
        let prefix = if self.ssh { "git@github.com:" } else { "https://github.com/" };
        format!("{prefix}{self}.git")
    }
}

impl std::fmt::Display for GithubRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

fn valid_owner(owner: &str) -> bool {
    // El guion bajo lo llevan las cuentas gestionadas por una empresa.
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn valid_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && !name.starts_with('-')
        && ![".", ".."].contains(&name)
        && !name.to_ascii_lowercase().ends_with(".git")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_ways_to_name_a_repository_work() {
        let https = "https://github.com/ana/x.y.git";
        for (text, url) in [
            ("ana/x.y", https),
            (" ana/x.y.git\n", https),
            ("https://github.com/ana/x.y", https),
            ("https://GitHub.com/ana/x.y/", https),
            (https, https),
            ("git@github.com:ana/x.y.git", "git@github.com:ana/x.y.git"),
            ("git@github.com:ana/x.y", "git@github.com:ana/x.y.git"),
            ("ana_corp/.github", "https://github.com/ana_corp/.github.git"),
        ] {
            assert_eq!(GithubRepo::parse(text).map(|r| r.url()), Ok(url.into()), "{text}");
        }
    }

    #[test]
    fn anything_else_is_rejected() {
        let long = format!("ana/{}", "x".repeat(101));
        for text in [
            "",
            "ana",
            "ana/",
            "/x",
            "ana/x/y",
            "ana/..",
            "ana/.",
            "ana/.git",
            "ana/x.git.git",
            "../x",
            "-ana/x",
            "ana/-x",
            "--upload-pack=sh/x",
            "ana/x y",
            "ana/x\ny",
            "ana/x?y",
            "ana/x#y",
            "ana/ñ",
            "ana/x\u{202e}",
            "~/x",
            "https://github.com/ana",
            "https://github.com/ana/x/tree/main",
            "https://github.com//x",
            "https://gitlab.com/ana/x",
            "https://github.com.malo.com/ana/x",
            "https://github.com:8443/ana/x",
            "https://github.com@malo.com/ana/x",
            "http://github.com/ana/x",
            "git@gitlab.com:ana/x.git",
            "root@github.com:ana/x.git",
            "git@github.com:-oProxyCommand=sh/x",
            "ext::sh -c touch% x",
            "file:///tmp/x",
            &long,
        ] {
            assert!(GithubRepo::parse(text).is_err(), "{text}");
        }
        let error = GithubRepo::parse("https://ana:SECRETO@github.com/ana/x").unwrap_err();
        assert!(error.contains("token") && !error.contains("SECRETO"));
    }
}
