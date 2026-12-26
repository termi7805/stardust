use std::{
    env, fmt, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use serde::{Deserialize, de::DeserializeOwned};
use stardust_texts::t;

use crate::{
    review::{self, MAX_NAME, MAX_TEXT, SHORT_LIMIT},
    text::{clean, clean_block},
};

const FORMAT: u32 = 1;
const LIMIT: Duration = Duration::from_secs(60);
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(900);
const MOST_MISTAKES: usize = 10;
const MOST_MODULES: usize = 50;
const MOST_DISMISSALS: usize = 200;
const PREFIX: &str = "\nstardome: ";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Snag {
    Missing,
    Old,
    Failed(String),
    Refused(String),
}

impl fmt::Display for Snag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => t!(findings.missing),
            Self::Old => t!(stardome.old),
            Self::Failed(reason) | Self::Refused(reason) => reason,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Basic,
    Recommended,
    Strict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Block,
    Warn,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Profile(Profile),
    Ignored(Action),
    Module(String, Option<Action>),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Module {
    pub name: String,
    pub title: String,
    pub about: String,
    pub action: Action,
    pub own: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Dismissal {
    pub finding: String,
    pub path: String,
    pub rule: String,
    pub name: Option<String>,
    pub reason: String,
    pub expires: Option<String>,
    pub expired: bool,
    pub applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Dismissals {
    pub file: String,
    pub mistakes: Vec<String>,
    pub entries: Vec<Dismissal>,
    #[serde(skip)]
    pub left_out: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub format: u32,
    pub file: String,
    pub exists: bool,
    pub base: Option<String>,
    pub applied: bool,
    pub mistakes: Vec<String>,
    pub profile: Profile,
    pub ignored_settings: Action,
    pub modules: Vec<Module>,
    pub exceptions: Vec<serde_json::Value>,
    pub dismissals: Dismissals,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Tool {
    pub version: String,
    pub ready: bool,
    pub detail: Option<String>,
    pub download: Option<u64>,
}

#[derive(Deserialize)]
struct Tools {
    betterleaks: Tool,
}

impl Profile {
    pub const ALL: [Self; 3] = [Self::Basic, Self::Recommended, Self::Strict];

    fn word(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Recommended => "recommended",
            Self::Strict => "strict",
        }
    }
}

impl Action {
    fn word(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Warn => "warn",
            Self::Off => "off",
        }
    }
}

fn shorten(texts: &mut [&mut String], max: usize) {
    texts.iter_mut().for_each(|text| **text = clean(text, max));
}

fn told<T: DeserializeOwned>(answer: &[u8]) -> Result<T, Snag> {
    serde_json::from_slice(answer).map_err(|_| Snag::Failed(t!(findings.other_format).into()))
}

fn is_module(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b":_-./".contains(&byte);
    !name.is_empty() && !name.starts_with('-') && name.bytes().all(plain)
}

impl Dismissal {
    pub fn is(&self, finding: &str, path: &str) -> bool {
        self.finding == finding && self.path == path
    }
}

impl Rules {
    pub fn read(folder: &Path) -> Result<Self, Snag> {
        Self::parse(&ask(command(Some(folder))?, folder, &["settings"], LIMIT)?)
    }

    fn parse(answer: &[u8]) -> Result<Self, Snag> {
        let mut rules: Self = told(answer)?;
        if rules.format != FORMAT {
            return Err(Snag::Failed(t!(findings.other_format).into()));
        }
        let Self { file, base, mistakes, modules, dismissals, .. } = &mut rules;
        shorten(&mut [file, &mut dismissals.file], MAX_NAME);
        base.iter_mut().for_each(|base| shorten(&mut [base], MAX_NAME));
        for mistakes in [mistakes, &mut dismissals.mistakes] {
            mistakes.truncate(MOST_MISTAKES);
            mistakes.iter_mut().for_each(|mistake| shorten(&mut [mistake], MAX_TEXT));
        }
        modules.retain(|module| is_module(&module.name));
        modules.truncate(MOST_MODULES);
        for Module { title, about, .. } in modules {
            shorten(&mut [title], MAX_NAME);
            shorten(&mut [about], MAX_TEXT);
        }
        let entries = &mut dismissals.entries;
        entries.retain(|entry| review::is_id(&entry.finding));
        dismissals.left_out = entries.len().saturating_sub(MOST_DISMISSALS);
        entries.truncate(MOST_DISMISSALS);
        for Dismissal { rule, name, reason, expires, .. } in entries {
            shorten(&mut [rule, reason], MAX_TEXT);
            name.iter_mut().chain(expires).for_each(|text| shorten(&mut [text], MAX_NAME));
        }
        Ok(rules)
    }

    pub fn change(folder: &Path, change: &Change) -> Result<(), Snag> {
        let (key, value) = change.words();
        ask(command(Some(folder))?, folder, &["set", key, value], LIMIT).map(drop)
    }

    pub fn restore(folder: &Path, finding: &str, path: &str) -> Result<(), Snag> {
        let file = format!("--file={path}");
        ask(command(Some(folder))?, folder, &["restore", finding, &file], LIMIT).map(drop)
    }
}

impl Change {
    fn words(&self) -> (&str, &'static str) {
        match self {
            Self::Profile(profile) => ("profile", profile.word()),
            Self::Ignored(action) => ("ignored_settings", action.word()),
            Self::Module(name, Some(action)) => (name, action.word()),
            Self::Module(name, None) => (name, "default"),
        }
    }
}

impl Tool {
    pub fn read() -> Result<Self, Snag> {
        Self::parse(ask(command(None)?, &env::temp_dir(), &["tools"], SHORT_LIMIT))
    }

    fn parse(answer: Result<Vec<u8>, Snag>) -> Result<Self, Snag> {
        let answer = answer.map_err(|snag| match snag {
            Snag::Refused(_) => Snag::Old,
            other => other,
        })?;
        let Tools { betterleaks: mut tool } = told(&answer)?;
        shorten(&mut [&mut tool.version], MAX_NAME);
        tool.detail.iter_mut().for_each(|detail| shorten(&mut [detail], MAX_TEXT));
        Ok(tool)
    }

    pub fn download() -> Result<(), Snag> {
        ask(command(None)?, &env::temp_dir(), &["download"], DOWNLOAD_LIMIT).map(drop)
    }
}

pub struct NewDismissal {
    pub id: String,
    pub path: PathBuf,
    pub reason: String,
    pub base: String,
}

impl NewDismissal {
    pub fn write(&self, folder: &Path) -> Result<(), Snag> {
        self.write_with(command(Some(folder))?, folder)
    }

    fn write_with(&self, command: Command, folder: &Path) -> Result<(), Snag> {
        let Self { id, path, reason, base } = self;
        let Some(path) = path.to_str() else {
            return Err(Snag::Failed(t!(findings.odd_path).into()));
        };
        let path = if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() };
        let [reason, file, base] = [("reason", reason), ("file", &path), ("base", base)]
            .map(|(k, v)| format!("--{k}={v}"));
        ask(command, folder, &["ignore", id, &reason, &file, &base], LIMIT).map(drop)
    }
}

fn command(outside: Option<&Path>) -> Result<Command, Snag> {
    review::program(outside).map(Command::new).ok_or(Snag::Missing)
}

fn ask(
    mut command: Command,
    folder: &Path,
    args: &[&str],
    limit: Duration,
) -> Result<Vec<u8>, Snag> {
    command.args(args).current_dir(folder).env("LC_ALL", review::locale());
    if !folder.is_dir() {
        let folder = clean(&folder.display().to_string(), MAX_TEXT);
        return Err(Snag::Failed(t!(stardome.no_folder, folder = folder)));
    }
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::TimedOut => t!(stardome.late).to_owned(),
        _ => e.to_string(),
    };
    let (status, answer, errors) =
        review::run(command, limit).map_err(|e| Snag::Failed(failed(e)))?;
    if status.success() {
        return Ok(answer);
    }
    let errors = format!("\n{}", String::from_utf8_lossy(&errors));
    let reason = errors.rsplit_once(PREFIX).map_or(errors.as_str(), |(_, reason)| reason);
    Err(Snag::Refused(match reason.trim() {
        "" => t!(findings.other_format).to_owned(),
        reason => clean_block(reason, MAX_TEXT),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"format":1,"file":"stardome.toml","exists":true,"base":"main",
        "applied":false,"mistakes":[],"profile":"strict","ignoredSettings":"warn",
        "modules":[
            {"name":"stardome:traps","title":"Traps\u202e","about":"Tests","action":"warn","own":true},
            {"name":"--base","title":"Odd","about":"","action":"off","own":false}],
        "exceptions":[{"target":"in = \"docs/**\"","action":"off"}],
        "dismissals":{"file":"stardome-dismissals.toml","mistakes":[],"entries":[
            {"finding":"0123456789ab","path":"src/a.rs","rule":"stardome:traps/skipped",
             "name":"Disabled test","reason":"Slow","expires":"2027-01-01","expired":false,
             "applied":false},
            {"finding":"--file","path":"b","rule":"r","name":null,"reason":"x","expires":null,
             "expired":false,"applied":true}]}}"#;

    #[test]
    fn the_rules_of_a_project_are_read() {
        let rules = Rules::parse(ANSWER.as_bytes()).unwrap();
        assert_eq!((rules.profile, rules.ignored_settings), (Profile::Strict, Action::Warn));
        assert_eq!((rules.base.as_deref(), rules.applied), (Some("main"), false));
        assert_eq!(rules.exceptions.len(), 1);
        let [module] = &rules.modules[..] else { panic!("{:?}", rules.modules) };
        assert_eq!((module.action, module.own), (Action::Warn, true));
        assert!(!module.title.contains('\u{202e}'), "{}", module.title);
        let [entry] = &rules.dismissals.entries[..] else { panic!("{:?}", rules.dismissals) };
        assert!(entry.is("0123456789ab", "src/a.rs") && !entry.is("0123456789ab", "src/b.rs"));
        assert_eq!(entry.expires.as_deref(), Some("2027-01-01"));
    }

    #[test]
    fn long_lists_are_cut_and_counted() {
        let mut answer: serde_json::Value = serde_json::from_str(ANSWER).unwrap();
        let one = answer["dismissals"]["entries"][0].clone();
        answer["dismissals"]["entries"] = vec![one; MOST_DISMISSALS + 3].into();
        answer["mistakes"] = vec!["bad"; MOST_MISTAKES + 1].into();
        let rules = Rules::parse(answer.to_string().as_bytes()).unwrap();
        assert_eq!(rules.dismissals.entries.len(), MOST_DISMISSALS);
        assert_eq!((rules.dismissals.left_out, rules.mistakes.len()), (3, MOST_MISTAKES));
    }

    #[test]
    fn other_answers_are_an_error() {
        let newer = ANSWER.replacen("\"format\":1", "\"format\":2", 1);
        for answer in ["", "{}", "no", &newer] {
            assert!(matches!(Rules::parse(answer.as_bytes()), Err(Snag::Failed(_))), "{answer}");
        }
    }

    #[test]
    fn an_old_program_is_told_apart() {
        let refused = Tool::parse(Err(Snag::Refused("usage".into())));
        assert_eq!(refused, Err(Snag::Old));
        let late = Snag::Failed("late".into());
        assert_eq!(Tool::parse(Err(late.clone())), Err(late));
        let answer = r#"{"betterleaks":{"version":"1.6.1","ready":false,"detail":"missing",
            "download":8200000}}"#;
        let tool = Tool::parse(Ok(answer.into())).unwrap();
        assert_eq!((tool.ready, tool.download), (false, Some(8_200_000)));
    }

    #[test]
    fn each_change_has_its_words() {
        let traps = || "stardome:traps".to_owned();
        for (change, words) in [
            (Change::Profile(Profile::Basic), ("profile", "basic")),
            (Change::Ignored(Action::Block), ("ignored_settings", "block")),
            (Change::Module(traps(), Some(Action::Off)), ("stardome:traps", "off")),
            (Change::Module(traps(), None), ("stardome:traps", "default")),
        ] {
            assert_eq!(change.words(), words);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dismissal_is_asked_for_and_its_refusal_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let shell = |body: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", body, "stardome"]);
            command
        };
        let new = NewDismissal {
            id: "0123456789ab".into(),
            path: "src/a b.rs".into(),
            reason: "--base=x it's \"fine\"".into(),
            base: "main".into(),
        };
        new.write_with(shell(r#"printf '%s\n' "$@" > asked"#), dir.path()).unwrap();
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        let words = [
            "ignore",
            "0123456789ab",
            "--reason=--base=x it's \"fine\"",
            "--file=src/a b.rs",
            "--base=main",
        ];
        assert_eq!(asked.lines().collect::<Vec<_>>(), words);

        let refused = new.write_with(
            shell("printf 'Reviewing…\\nstardome: not saved\\n  a\\n' >&2; exit 2"),
            dir.path(),
        );
        assert_eq!(refused, Err(Snag::Refused("not saved\n  a".into())));
        let silent = new.write_with(shell("exit 2"), dir.path());
        assert!(matches!(silent, Err(Snag::Refused(reason)) if !reason.is_empty()));
        let late = ask(shell("sleep 60"), dir.path(), &[], Duration::from_millis(100));
        assert!(matches!(late, Err(Snag::Failed(_))), "{late:?}");
        let gone = ask(shell("exit 0"), &dir.path().join("gone"), &[], LIMIT);
        assert!(matches!(gone, Err(Snag::Failed(reason)) if reason.contains("gone")));
    }
}
