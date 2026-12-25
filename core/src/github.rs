use crate::Problem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
    pub ssh: bool,
}

impl GithubRepo {
    pub fn parse(text: &str) -> Result<Self, Problem> {
        let text = text.trim();
        let (path, ssh) = if let Some(rest) = text.strip_prefix("https://") {
            let (host, path) = rest.split_once('/').ok_or(Problem::NotARepository)?;
            if host.contains('@') {
                return Err(Problem::AddressWithToken);
            }
            if !host.eq_ignore_ascii_case("github.com") {
                return Err(Problem::OnlyGithub);
            }
            (path, false)
        } else if let Some(path) = text.strip_prefix("git@github.com:") {
            (path, true)
        } else if text.contains([':', '@']) {
            return Err(Problem::OnlyGithub);
        } else {
            (text, false)
        };
        let path = path.strip_suffix('/').unwrap_or(path);
        let (owner, name) = path.split_once('/').ok_or(Problem::NotARepository)?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        if valid_owner(owner) && valid_name(name) {
            Ok(Self { owner: owner.into(), name: name.into(), ssh })
        } else {
            Err(Problem::NotARepository)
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
        assert_eq!(error, Problem::AddressWithToken);
    }
}
