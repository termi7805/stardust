use std::{
    collections::HashMap,
    env, fmt,
    fs::{self, File, Metadata},
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
pub use stardust_core::Level;
use stardust_core::{Problem, text::short as clean};
use stardust_system::{
    files,
    process::{Group, is_program, own_group, restrain},
    programs,
};
use stardust_texts::{Lang, lang, t};

pub use author::{Author, HISTORY_FORMAT, Offers, history_format, offers, word};
pub use judge::{decided, judge};
pub use request::{MOST, level_label, listed, path_of, pending_lines, request};

mod author;
pub mod git;
mod judge;
mod request;

const NAME: &str = "stardome";
const FORMAT: u32 = 1;
pub const MAX_TEXT: usize = 1000;
pub const MAX_NAME: usize = 40;
const MAX_REMARKS: usize = 5;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const LIMIT: Duration = Duration::from_secs(300);
const SHORT_LIMIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);
const MEMORY: u64 = 2 * 1024 * 1024 * 1024;
const MOST_CPU: Duration = Duration::from_secs(600);
const MAX_FINDINGS: usize = 2000;
pub const MOST_KINDS: usize = 50;
const FAREWELL: Duration = Duration::from_secs(5);

static LEAVING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicUsize = AtomicUsize::new(0);

pub struct Busy(());

impl Default for Busy {
    fn default() -> Self {
        Self::new()
    }
}

impl Busy {
    pub fn new() -> Self {
        BUSY.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn leave() {
    LEAVING.store(true, Ordering::SeqCst);
    rest();
}

pub fn is_leaving() -> bool {
    LEAVING.load(Ordering::SeqCst)
}

pub fn rest() {
    let start = Instant::now();
    while BUSY.load(Ordering::SeqCst) > 0 && start.elapsed() < FAREWELL {
        thread::sleep(PAUSE);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub id: Option<String>,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub gone: Option<usize>,
    pub columns: Option<(usize, Option<usize>)>,
    pub level: Level,
    pub blocks: bool,
    pub name: Option<String>,
    pub known: Option<bool>,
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
    pub whole: bool,
    pub blocking: bool,
    pub more: usize,
    pub since: Option<Since>,
    files: HashMap<PathBuf, Level>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Since {
    #[serde(default)]
    pub partial: bool,
    pub gone: Vec<Past>,
    pub unclear: Vec<Past>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Past {
    severity: Level,
    pub name: Option<String>,
    pub path: PathBuf,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pending {
    pub kinds: Vec<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

pub fn is_kind(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    let starts = name.starts_with(|first: char| first.is_ascii_alphanumeric());
    starts && name.len() <= MAX_NAME && name.bytes().all(plain)
}

pub fn kinds(mut names: Vec<String>) -> Vec<String> {
    names.retain(|name| is_kind(name));
    names.truncate(MOST_KINDS);
    names
}

impl From<Trouble> for Problem {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Missing => Self::NoStardome,
            Trouble::OtherFormat => Self::StardomeFormat,
            Trouble::Failed(reason) => Self::ReviewFailed { reason },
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
    #[serde(default)]
    verdict: String,
    #[serde(default = "yes")]
    complete: bool,
    #[serde(default, rename = "moreFindings")]
    more: usize,
    earlier: Option<Since>,
}

fn yes() -> bool {
    true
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
    #[serde(default, rename = "morePlaces")]
    more: usize,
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
    earlier: Option<bool>,
}

impl Since {
    fn plain(mut self) -> Self {
        for past in self.gone.iter_mut().chain(&mut self.unclear) {
            let name = past.name.take().map(|name| clean(&name, MAX_NAME));
            past.name = name.filter(|name| !name.is_empty());
            past.reason = clean(&past.reason, MAX_TEXT);
        }
        self.gone.truncate(MAX_FINDINGS);
        self.unclear.truncate(MAX_FINDINGS);
        self
    }
}

impl Past {
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(level_label(self.severity))
    }
}

impl Place {
    fn columns(&self) -> Option<(usize, Option<usize>)> {
        let from = self.column.filter(|column| *column > 0)?;
        let ends_here = self.end_line == self.line;
        Some((from, self.end_column.filter(|end| ends_here && *end > from)))
    }
}

impl Review {
    pub fn ask(
        program: &Path,
        folder: &Path,
        base: &str,
        by: &[String],
        earlier: Option<&str>,
        limit: Duration,
        stop: &AtomicBool,
    ) -> Result<Vec<u8>, Trouble> {
        let own = tempfile::Builder::new().prefix("stardust-review-").tempdir().map_err(failed)?;
        let compared = earlier.map(|text| {
            let file = own.path().join("earlier.json");
            fs::write(&file, text).map(|()| ["--earlier".into(), file.into_os_string()])
        });
        let compared = compared.transpose().map_err(failed)?;
        let mut command = Command::new(program);
        command
            .args(["check", "--changes", "--format", "summary", "--base", base])
            .args(by)
            .args(compared.iter().flatten())
            .current_dir(folder)
            .envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, own.path())))
            .env("LC_ALL", locale());
        let (status, answer, errors) = run_until(command, limit, stop).map_err(failed)?;
        if matches!(status.code(), Some(0 | 1 | 3)) {
            return Ok(answer);
        }
        Err(refused(&errors))
    }

    pub fn told(answer: &[u8], base: &str) -> Result<Self, Trouble> {
        Ok(Self { base: base.to_owned(), ..Self::parse(answer)? })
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
            whole: told.complete && told.verdict != "incomplete",
            blocking: told.verdict == "blocking",
            more: told.more,
            since: told.earlier.map(Since::plain),
            ..Self::default()
        };
        for group in told.findings {
            let (text, fix) = (clean(&group.text, MAX_TEXT), clean(&group.fix, MAX_TEXT));
            let name = group.name.map(|name| clean(&name, MAX_NAME)).filter(|n| !n.is_empty());
            let inside = |place: &Place| {
                place.path.components().all(|part| matches!(part, Component::Normal(_)))
            };
            review.more = review.more.saturating_add(group.more);
            for place in group.places.into_iter().filter(inside) {
                if review.findings.len() == MAX_FINDINGS {
                    review.more = review.more.saturating_add(1);
                    continue;
                }
                let columns = place.columns();
                let Place { id, path, line, removed, earlier, .. } = place;
                let line = line.filter(|line| *line > 0);
                let level = review.files.entry(path.clone()).or_insert(group.severity);
                *level = group.severity.max(*level);
                review.findings.push(Finding {
                    id: id.filter(|id| is_id(id)),
                    path,
                    line: line.filter(|_| !removed),
                    gone: line.filter(|_| removed),
                    columns,
                    level: group.severity,
                    blocks: group.blocks,
                    name: name.clone(),
                    known: earlier,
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
        self.keep_since(|past| past.severity >= least);
        self.left_out = all - self.findings.len();
        self
    }

    pub fn only(mut self, wanted: impl Fn(&Path) -> bool) -> Self {
        self.findings.retain(|finding| wanted(&finding.path));
        self.files.retain(|path, _| wanted(path));
        self.keep_since(|past| wanted(&past.path));
        self
    }

    fn keep_since(&mut self, wanted: impl Fn(&Past) -> bool) {
        if let Some(since) = &mut self.since {
            since.gone.retain(&wanted);
            since.unclear.retain(&wanted);
        }
    }

    pub fn alone(mut self) -> Self {
        self.since = None;
        self.findings.iter_mut().for_each(|finding| finding.known = None);
        self
    }

    pub fn known(&self, before: bool) -> usize {
        self.findings.iter().filter(|finding| finding.known == Some(before)).count()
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

fn refused(errors: &[u8]) -> Trouble {
    let reason = String::from_utf8_lossy(errors);
    Trouble::Failed(match reason.lines().last().unwrap_or_default().trim() {
        "" => t!(findings.cut_short).into(),
        reason => clean(reason, MAX_TEXT),
    })
}

fn failed(e: io::Error) -> Trouble {
    Trouble::Failed(match e.kind() {
        io::ErrorKind::TimedOut => t!(stardome.late).into(),
        io::ErrorKind::FileTooLarge => t!(findings.too_long).into(),
        _ => clean(&e.to_string(), MAX_TEXT),
    })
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

pub fn version_at(program: &Path) -> Result<String, Trouble> {
    version_of(Command::new(program), SHORT_LIMIT)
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

type Ran = (ExitStatus, Vec<u8>, Vec<u8>);

pub fn run(command: Command, limit: Duration) -> io::Result<Ran> {
    run_until(command, limit, &AtomicBool::new(false))
}

pub fn run_given(command: Command, input: &[u8], limit: Duration) -> io::Result<Ran> {
    let mut given = tempfile::tempfile()?;
    given.write_all(input)?;
    given.rewind()?;
    run_fed(command, given.into(), limit, &AtomicBool::new(false))
}

fn run_until(command: Command, limit: Duration, stop: &AtomicBool) -> io::Result<Ran> {
    run_fed(command, Stdio::null(), limit, stop)
}

fn run_fed(
    mut command: Command,
    input: Stdio,
    limit: Duration,
    stop: &AtomicBool,
) -> io::Result<Ran> {
    let _busy = Busy::new();
    let stopped = || stop.load(Ordering::Relaxed) || is_leaving();
    if stopped() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let (answer, errors) = (tempfile::tempfile()?, tempfile::tempfile()?);
    own_group(&mut command);
    programs::complete(&mut command);
    let mut child =
        command.stdin(input).stdout(answer.try_clone()?).stderr(errors.try_clone()?).spawn()?;
    let group = Group::of(Some(child.id()));
    restrain(child.id(), MEMORY, MOST_CPU);
    let start = Instant::now();
    let too_long = || [&answer, &errors].iter().any(|f| f.metadata().is_ok_and(is_too_long));
    let end = loop {
        if let Some(status) = child.try_wait()? {
            break Ok(status);
        }
        if stopped() {
            break Err(io::ErrorKind::Interrupted);
        }
        if start.elapsed() > limit {
            break Err(io::ErrorKind::TimedOut);
        }
        if too_long() {
            break Err(io::ErrorKind::FileTooLarge);
        }
        thread::sleep(PAUSE);
    };
    match end {
        Ok(status) if status.code().is_some() => group.ended(),
        _ => drop(group),
    }
    match end {
        Ok(_) if too_long() => Err(io::ErrorKind::FileTooLarge.into()),
        Ok(status) => Ok((status, written(answer)?, written(errors)?)),
        Err(why) => {
            child.wait()?;
            Err(why.into())
        }
    }
}

fn is_too_long(meta: Metadata) -> bool {
    meta.len() > MAX_BYTES
}

fn written(mut file: File) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    file.rewind()?;
    file.take(MAX_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn program(outside: Option<&Path>) -> Option<PathBuf> {
    first(usual_folders(), own_folder(), outside)
}

fn first(
    usual: impl Iterator<Item = PathBuf>,
    own: Option<PathBuf>,
    outside: Option<&Path>,
) -> Option<PathBuf> {
    find(NAME, usual.chain(own), outside)
}

pub fn brought(outside: Option<&Path>) -> Option<PathBuf> {
    let own = own_folder();
    find(NAME, usual_folders().filter(|folder| Some(folder) != own.as_ref()), outside)
}

pub fn own_folder() -> Option<PathBuf> {
    Some(stardust_system::data().ok()?.join(NAME))
}

pub fn own_program() -> Option<PathBuf> {
    find(NAME, own_folder().into_iter(), None)
}

pub fn file_name(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

fn usual_folders() -> impl Iterator<Item = PathBuf> {
    let home = env::home_dir();
    let own = [".local/bin", ".cargo/bin"].map(|bin| home.as_ref().map(|home| home.join(bin)));
    let programs = env::var_os("LOCALAPPDATA").filter(|_| cfg!(windows));
    let programs = programs.map(|folder| PathBuf::from(folder).join("Programs/Stardome"));
    in_path().into_iter().chain(own.into_iter().flatten()).chain(programs)
}

fn in_path() -> Vec<PathBuf> {
    env::split_paths(&programs::path()).collect()
}

pub fn tool(name: &str, first: Option<PathBuf>) -> Option<PathBuf> {
    find(name, first.into_iter().chain(in_path()), None)
}

fn find(
    name: &str,
    folders: impl Iterator<Item = PathBuf>,
    outside: Option<&Path>,
) -> Option<PathBuf> {
    let outside = outside.map(|folder| files::real(folder).unwrap_or(folder.to_owned()));
    folders
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(file_name(name)))
        .filter(|file| file.metadata().is_ok_and(|meta| is_program(&meta)))
        .filter_map(|file| files::real(&file).ok())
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
        assert_eq!(review.of(Path::new("src/b.rs")).next().unwrap().gone, Some(9));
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
            earlier: None,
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
            let folder = files::real(dir.path()).unwrap().join(name);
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
        let found = find(NAME, folders.into_iter(), Some(&project)).unwrap();
        assert_eq!(found, bin.join(NAME));
        let own = place("own", "exit 0");
        let both = first([bin.clone()].into_iter(), Some(own.clone()), None);
        assert_eq!(both, Some(bin.join(NAME)), "manda la de la persona");
        let only = first([project.clone()].into_iter(), Some(own.clone()), Some(&project));
        assert_eq!(only, Some(own.join(NAME)));
        let info = |body: &str| {
            let folder = place("info", body);
            version_of(Command::new(folder.join(NAME)), LIMIT)
        };
        let told = info(r#"[ "$1" = info ] && echo '{"version":"1.2.0","summaryFormat":1}'"#);
        assert_eq!(told, Ok("1.2.0".into()));
        let newer = info(r#"echo '{"version":"2.0.0","summaryFormat":2}'"#);
        assert_eq!(newer, Err(Trouble::OtherFormat));
        assert_eq!(info("exit 2"), Err(Trouble::OtherFormat));

        let go = AtomicBool::new(false);
        let failed = Review::ask(&found, &project, "HEAD", &[], None, LIMIT, &go);
        assert_eq!(failed, Err(Trouble::Failed("no".into())));

        fs::write(project.join("slow"), "").unwrap();
        let start = Instant::now();
        let late =
            Review::ask(&found, &project, "HEAD", &[], None, Duration::from_millis(200), &go);
        assert!(matches!(late, Err(Trouble::Failed(_))), "{late:?}");
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn what_does_not_fit_is_counted() {
        let review = Review::parse(ANSWER.as_bytes()).unwrap();
        assert_eq!((review.whole, review.more), (false, 0));
        let more = ANSWER.replace("\"morePlaces\": 0", "\"morePlaces\": 2");
        let more = more.replace("\"moreFindings\": 0", "\"moreFindings\": 3");
        assert_eq!(Review::parse(more.as_bytes()).unwrap().more, 7);
        let place = r#"{"id": "3", "path": "src/a.rs", "line": null, "removed": false}"#;
        let many = ANSWER.replace(place, &vec![place; MAX_FINDINGS + 5].join(","));
        let many = Review::parse(many.as_bytes()).unwrap();
        assert_eq!((many.findings.len(), many.more), (MAX_FINDINGS, 7));
        let only = review.only(|path| path == Path::new("src/b.rs"));
        assert_eq!((only.findings.len(), only.level_in(Path::new("src/a.rs"))), (1, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_review_has_limits_and_leaves_nothing_behind() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(NAME);
        let write = |body: &str| {
            let draft = program.with_extension("draft");
            fs::write(&draft, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&draft, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(Command::new("cp").args([&draft, &program]).status().unwrap().success());
        };
        let ask =
            |stop: &AtomicBool| Review::ask(&program, dir.path(), "HEAD", &[], None, LIMIT, stop);
        let go = AtomicBool::new(false);
        write(
            "sleep 0.5; ulimit -d; ulimit -t; echo $TMPDIR > where; [ -d \"$TMPDIR\" ] || exit 2",
        );
        let limits = String::from_utf8(ask(&go).unwrap()).unwrap();
        let limits: Vec<u64> = limits.lines().map(|line| line.parse().unwrap()).collect();
        assert_eq!(limits, [MEMORY / 1024, MOST_CPU.as_secs()]);
        let temporary = fs::read_to_string(dir.path().join("where")).unwrap();
        assert!(!Path::new(temporary.trim()).exists(), "{temporary}");
        write("yes");
        assert_eq!(ask(&go), Err(Trouble::Failed(t!(findings.too_long).into())));
        write("sleep 60 & echo $! > child; kill -9 $$");
        assert_eq!(ask(&go), Err(Trouble::Failed(t!(findings.cut_short).into())));
        let child = || {
            let pid = fs::read_to_string(dir.path().join("child")).ok()?;
            (!pid.is_empty()).then(|| PathBuf::from("/proc").join(pid.trim()))
        };
        let ends = |child: PathBuf| {
            let start = Instant::now();
            while fs::read_to_string(child.join("stat")).is_ok_and(|stat| !stat.contains(") Z ")) {
                assert!(start.elapsed() < Duration::from_secs(5), "sigue vivo");
                thread::sleep(PAUSE);
            }
        };
        ends(child().unwrap());
        fs::remove_file(dir.path().join("child")).unwrap();
        write("sleep 60 & echo $! > child; wait");
        thread::scope(|scope| {
            let asked = scope.spawn(|| ask(&go));
            while child().is_none() {
                thread::sleep(PAUSE);
            }
            go.store(true, Ordering::Relaxed);
            assert!(asked.join().unwrap().is_err());
        });
        ends(child().unwrap());
    }
}
