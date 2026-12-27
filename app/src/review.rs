use std::{
    collections::HashMap,
    env, fmt,
    fs::File,
    io::{self, Read, Seek},
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use stardust_system::process::{Group, is_program, own_group};
use stardust_texts::{Lang, lang, t};

use crate::{supplies::kinds, text::clean};

const NAME: &str = "stardome";
const FORMAT: u32 = 1;
pub const MAX_TEXT: usize = 1000;
pub const MAX_NAME: usize = 40;
const MAX_REMARKS: usize = 5;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(300);
const SHORT_LIMIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub id: Option<String>,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub columns: Option<(usize, Option<usize>)>,
    pub level: Level,
    pub blocks: bool,
    pub name: Option<String>,
    pub text: String,
    pub fix: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub title: String,
    pub base: String,
    pub note: Option<String>,
    pub remarks: Vec<String>,
    pub pending: Option<Pending>,
    pub findings: Vec<Finding>,
    pub left_out: usize,
    files: HashMap<PathBuf, Level>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pending {
    pub kinds: Vec<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Missing,
    OtherFormat,
    Failed(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str(t!(findings.missing)),
            Self::OtherFormat => f.write_str(t!(findings.other_format)),
            Self::Failed(reason) => f.write_str(&t!(findings.failed, reason = reason)),
        }
    }
}

#[derive(Deserialize)]
struct Format {
    format: u32,
}

#[derive(Deserialize)]
struct Told {
    title: String,
    findings: Vec<Alike>,
    notes: Vec<String>,
    #[serde(default)]
    remarks: Vec<String>,
    #[serde(default)]
    pending: Vec<Pending>,
}

#[derive(Deserialize)]
struct Alike {
    severity: Level,
    #[serde(default)]
    blocks: bool,
    name: Option<String>,
    text: String,
    fix: String,
    places: Vec<Place>,
}

#[derive(Deserialize)]
struct Place {
    id: Option<String>,
    path: PathBuf,
    line: Option<usize>,
    column: Option<usize>,
    #[serde(rename = "endLine")]
    end_line: Option<usize>,
    #[serde(rename = "endColumn")]
    end_column: Option<usize>,
    removed: bool,
}

impl Place {
    fn columns(&self) -> Option<(usize, Option<usize>)> {
        let from = self.column.filter(|column| *column > 0)?;
        let ends_here = self.end_line == self.line;
        Some((from, self.end_column.filter(|end| ends_here && *end > from)))
    }
}

impl Review {
    pub fn read(folder: &Path, base: &str) -> Result<Self, Trouble> {
        Self::ask(&program(Some(folder)).ok_or(Trouble::Missing)?, folder, base, LIMIT)
    }

    fn ask(program: &Path, folder: &Path, base: &str, limit: Duration) -> Result<Self, Trouble> {
        let mut command = Command::new(program);
        command
            .args(["check", "--changes", "--format", "summary", "--base", base])
            .current_dir(folder)
            .env("LC_ALL", locale());
        let failed = |e: io::Error| Trouble::Failed(e.to_string());
        let (status, answer, errors) = run(command, limit).map_err(failed)?;
        if matches!(status.code(), Some(0 | 1 | 3)) {
            let review = Self::parse(&answer)?;
            return Ok(Self { base: base.to_owned(), ..review });
        }
        let reason = String::from_utf8_lossy(&errors);
        Err(Trouble::Failed(clean(reason.lines().last().unwrap_or_default(), MAX_TEXT)))
    }

    fn parse(answer: &[u8]) -> Result<Self, Trouble> {
        let known = |answer| serde_json::from_slice::<Format>(answer).ok();
        if known(answer).is_none_or(|told| told.format != FORMAT) {
            return Err(Trouble::OtherFormat);
        }
        let told: Told = serde_json::from_slice(answer).map_err(|_| Trouble::OtherFormat)?;
        let mut review = Self {
            title: clean(&told.title, MAX_TEXT),
            note: told.notes.first().map(|note| clean(note, MAX_TEXT)),
            remarks: told
                .remarks
                .iter()
                .take(MAX_REMARKS)
                .map(|one| clean(one, MAX_TEXT))
                .collect(),
            pending: told.pending.into_iter().find_map(|pending| {
                let kinds = kinds(pending.kinds);
                (!kinds.is_empty()).then_some(Pending { kinds, ..pending })
            }),
            ..Self::default()
        };
        for group in told.findings {
            let (text, fix) = (clean(&group.text, MAX_TEXT), clean(&group.fix, MAX_TEXT));
            let name = group.name.map(|name| clean(&name, MAX_NAME)).filter(|n| !n.is_empty());
            let inside = |place: &Place| {
                place.path.components().all(|part| matches!(part, Component::Normal(_)))
            };
            for place in group.places.into_iter().filter(inside) {
                let columns = place.columns();
                let Place { id, path, line, removed, .. } = place;
                let level = review.files.entry(path.clone()).or_insert(group.severity);
                *level = group.severity.max(*level);
                review.findings.push(Finding {
                    id: id.filter(|id| is_id(id)),
                    path,
                    line: line.filter(|line| *line > 0 && !removed),
                    columns,
                    level: group.severity,
                    blocks: group.blocks,
                    name: name.clone(),
                    text: text.clone(),
                    fix: fix.clone(),
                });
            }
        }
        Ok(review)
    }

    pub fn from(mut self, least: Level) -> Self {
        let all = self.findings.len();
        self.findings.retain(|finding| finding.level >= least);
        self.files.retain(|_, level| *level >= least);
        self.left_out = all - self.findings.len();
        self
    }

    pub fn of(&self, path: &Path) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(move |finding| finding.path == path)
    }

    pub fn level(&self) -> Option<Level> {
        self.files.values().max().copied()
    }

    pub fn under(&self, path: &Path) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(move |finding| finding.path.starts_with(path))
    }

    pub fn count_in(&self, path: &Path) -> usize {
        self.under(path).count()
    }

    pub fn level_in(&self, path: &Path) -> Option<Level> {
        let inside = self.files.iter().filter(|(file, _)| file.starts_with(path));
        inside.map(|(_, level)| *level).max()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    version: String,
    summary_format: u32,
}

pub fn version() -> Result<String, Trouble> {
    let command = Command::new(program(None).ok_or(Trouble::Missing)?);
    version_of(command, SHORT_LIMIT)
}

fn version_of(mut command: Command, limit: Duration) -> Result<String, Trouble> {
    command.arg("info");
    let (_, answer, _) = run(command, limit).map_err(|e| Trouble::Failed(e.to_string()))?;
    match serde_json::from_slice::<Info>(&answer) {
        Ok(info) if info.summary_format == FORMAT => Ok(clean(&info.version, MAX_NAME)),
        _ => Err(Trouble::OtherFormat),
    }
}

pub fn locale() -> &'static str {
    match lang() {
        Lang::Es => "es_ES.UTF-8",
        Lang::En => "en_US.UTF-8",
    }
}

pub fn is_id(text: &str) -> bool {
    (8..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn run(mut command: Command, limit: Duration) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (answer, errors) = (tempfile::tempfile()?, tempfile::tempfile()?);
    own_group(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(answer.try_clone()?)
        .stderr(errors.try_clone()?)
        .spawn()?;
    let group = Group::of(Some(child.id()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > limit {
            drop(group);
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(PAUSE);
    };
    group.ended();
    Ok((status, written(answer)?, written(errors)?))
}

fn written(mut file: File) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    file.rewind()?;
    file.take(MAX_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn program(outside: Option<&Path>) -> Option<PathBuf> {
    let home = env::home_dir();
    let own = home.iter().flat_map(|home| [".local/bin", ".cargo/bin"].map(|bin| home.join(bin)));
    let path = env::var_os("PATH").unwrap_or_default();
    find(env::split_paths(&path).chain(own), outside)
}

fn find(folders: impl Iterator<Item = PathBuf>, outside: Option<&Path>) -> Option<PathBuf> {
    let outside = outside.map(|folder| folder.canonicalize().unwrap_or(folder.to_owned()));
    folders
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(format!("{NAME}{}", env::consts::EXE_SUFFIX)))
        .filter(|file| file.metadata().is_ok_and(|meta| is_program(&meta)))
        .filter_map(|file| file.canonicalize().ok())
        .find(|file| outside.as_ref().is_none_or(|folder| !file.starts_with(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{
        "format": 1, "version": "0.1.0", "verdict": "blocking", "complete": false, "base": "abc",
        "title": "2 findings\u202e", "moreFindings": 0, "moreNotes": 0, "notes": ["a note", "more"],
        "findings": [
            {"rule": "x/key", "severity": "high", "blocks": true, "text": "A key.", "fix": "Out.",
             "name": "Key\u202e", "morePlaces": 0, "places": [
                {"id": "0123456789ab", "path": "src/a.rs", "line": 3, "column": 5, "endLine": 3,
                 "endColumn": 9, "removed": false},
                {"id": "2", "path": "src/b.rs", "line": 9, "removed": true}]},
            {"rule": "x/test", "severity": "low", "blocks": false, "text": "A test.", "fix": "Back.",
             "morePlaces": 0, "places": [
                {"id": "3", "path": "src/a.rs", "line": null, "removed": false}]}
        ]}"#;

    #[test]
    fn each_file_gets_its_findings() {
        let review = Review::parse(ANSWER.as_bytes()).unwrap();
        let lines = |path: &str| review.of(Path::new(path)).map(|f| f.line).collect::<Vec<_>>();
        assert_eq!(lines("src/a.rs"), [Some(3), None]);
        assert_eq!(lines("src/b.rs"), [None], "la línea quitada ya no está");
        assert_eq!(review.level(), Some(Level::High));
        assert_eq!(review.level_in(Path::new("src")), Some(Level::High));
        assert_eq!(review.level_in(Path::new("sr")), None);
        assert_eq!(
            (review.count_in(Path::new("src")), review.count_in(Path::new("src/a.rs"))),
            (3, 2)
        );
        let first = &review.findings[0];
        assert_eq!(first.id.as_deref(), Some("0123456789ab"));
        assert_eq!(review.findings[1].id, None, "no es una huella");
        assert_eq!((first.columns, first.blocks), (Some((5, Some(9))), true));
        assert!(first.name.as_ref().is_some_and(|name| !name.contains('\u{202e}')));
        assert_eq!((review.findings[2].columns, &review.findings[2].name), (None, &None));
        assert_eq!(review.note.as_deref(), Some("a note"));
        assert!(!review.title.contains('\u{202e}'), "{}", review.title);
    }

    #[test]
    fn what_waits_for_a_download_is_apart() {
        let review = Review::parse(ANSWER.as_bytes()).unwrap();
        assert_eq!((&review.pending, review.remarks.len()), (&None, 0));
        let more = r#""remarks": ["Data\u202e"], "pending": [{"module": "x", "title": null,
            "text": "t", "kinds": ["npm", "--remove"], "size": 9, "from": ["a"]}], "findings""#;
        let told = Review::parse(ANSWER.replacen("\"findings\"", more, 1).as_bytes()).unwrap();
        assert_eq!(told.pending, Some(Pending { kinds: vec!["npm".into()], size: Some(9) }));
        assert!(told.remarks[0].starts_with("Data") && !told.remarks[0].contains('\u{202e}'));
        assert_eq!(told.findings, review.findings);
    }

    #[test]
    fn a_fragment_ends_in_its_first_line() {
        let place = |column, end_line, end_column| Place {
            id: None,
            path: "a".into(),
            line: Some(3),
            column,
            end_line,
            end_column,
            removed: false,
        };
        assert_eq!(place(Some(2), Some(3), Some(6)).columns(), Some((2, Some(6))));
        assert_eq!(place(Some(2), Some(5), Some(6)).columns(), Some((2, None)));
        assert_eq!(place(Some(2), Some(3), Some(2)).columns(), Some((2, None)));
        for column in [None, Some(0)] {
            assert_eq!(place(column, Some(3), Some(6)).columns(), None);
        }
    }

    #[test]
    fn the_least_serious_can_be_left_out() {
        let review = || Review::parse(ANSWER.as_bytes()).unwrap();
        assert_eq!(review().from(Level::Low), review());
        let serious = review().from(Level::High);
        assert_eq!((serious.findings.len(), serious.left_out), (2, 1));
        assert_eq!(serious.level_in(Path::new("src/a.rs")), Some(Level::High));
        let none = ANSWER.replace("\"high\"", "\"medium\"");
        let none = Review::parse(none.as_bytes()).unwrap().from(Level::High);
        assert_eq!((none.level(), none.findings.len(), none.left_out), (None, 0, 3));
    }

    #[test]
    fn another_format_is_told_apart() {
        let other = ANSWER.replacen("\"format\": 1", "\"format\": 2", 1);
        for answer in [other.as_str(), "", "{}", "[]", r#"{"format": 1}"#] {
            assert_eq!(Review::parse(answer.as_bytes()), Err(Trouble::OtherFormat), "{answer}");
        }
    }

    #[test]
    fn a_path_outside_the_project_is_left_out() {
        for path in ["/etc/passwd", "../a.rs", "src/../../a.rs"] {
            let review = Review::parse(ANSWER.replace("src/a.rs", path).as_bytes()).unwrap();
            assert_eq!(review.findings.len(), 1, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_program_never_comes_from_the_project() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let place = |name: &str, body: &str| {
            let folder = dir.path().canonicalize().unwrap().join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(NAME), format!("#!/bin/sh\n{body}\n")).unwrap();
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(folder.join(NAME), mode).unwrap();
            folder
        };
        let (project, bin) = (
            place("project", "exit 0"),
            place("bin", "[ -e slow ] && sleep 60; echo no >&2; exit 2"),
        );
        let link = dir.path().join("link");
        fs::create_dir(&link).unwrap();
        std::os::unix::fs::symlink(project.join(NAME), link.join(NAME)).unwrap();
        let folders = [project.clone(), "relative".into(), link, bin.clone()];
        let found = find(folders.into_iter(), Some(&project)).unwrap();
        assert_eq!(found, bin.join(NAME));
        let info = |body: &str| {
            let folder = place("info", body);
            version_of(Command::new(folder.join(NAME)), LIMIT)
        };
        let told = info(r#"[ "$1" = info ] && echo '{"version":"1.2.0","summaryFormat":1}'"#);
        assert_eq!(told, Ok("1.2.0".into()));
        let newer = info(r#"echo '{"version":"2.0.0","summaryFormat":2}'"#);
        assert_eq!(newer, Err(Trouble::OtherFormat));
        assert_eq!(info("exit 2"), Err(Trouble::OtherFormat));

        let failed = Review::ask(&found, &project, "HEAD", LIMIT);
        assert_eq!(failed, Err(Trouble::Failed("no".into())));

        fs::write(project.join("slow"), "").unwrap();
        let start = Instant::now();
        let late = Review::ask(&found, &project, "HEAD", Duration::from_millis(200));
        assert!(matches!(late, Err(Trouble::Failed(_))), "{late:?}");
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
