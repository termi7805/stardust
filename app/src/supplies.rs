use std::{
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;
use stardust_system::process::{Group, own_group};
use stardust_texts::t;

use crate::{
    review::{self, MAX_NAME, MAX_TEXT},
    rules::{FORMAT, LIMIT, Snag, ask, command, told},
    text::clean,
};

const MOST_KINDS: usize = 50;
const LONGEST_LINE: u64 = 64 * 1024;
const PAUSE: Duration = Duration::from_millis(50);
const FAREWELL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Kind {
    pub ecosystem: String,
    pub date: Option<String>,
    pub days: Option<u64>,
    pub old: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Supplies {
    format: u32,
    pub ready: bool,
    pub data: Vec<Kind>,
    pub needed: Option<Vec<String>>,
    pub missing: Vec<String>,
    pub install: Option<u64>,
    pub update: Option<u64>,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Unusable,
    Unneeded,
    Absent,
    Partial,
    Old,
    Good,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub what: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Stopped,
    Failed(String),
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Plan {
        total: u64,
    },
    Progress {
        what: String,
        done: u64,
        total: u64,
    },
    Done,
    Error {
        kind: String,
        text: String,
    },
    #[serde(other)]
    Other,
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

pub fn megabytes(bytes: u64) -> String {
    match bytes.div_ceil(1_000_000) {
        0 | 1 => "1 MB".to_owned(),
        n => format!("{n} MB"),
    }
}

impl Progress {
    pub fn share(&self) -> f32 {
        if self.total == 0 { 0. } else { (self.done as f32 / self.total as f32).min(1.) }
    }
}

impl Supplies {
    pub fn read(folder: &Path) -> Result<Self, Snag> {
        let answer = match ask(command(folder)?, folder, &["tools"], LIMIT) {
            Err(Snag::Refused(_)) => return Err(older()),
            answer => answer?,
        };
        Self::parse(&answer)
    }

    fn parse(answer: &[u8]) -> Result<Self, Snag> {
        let mut supplies: Self = told(answer).map_err(|_| older())?;
        if supplies.format != FORMAT {
            return Err(Snag::Failed(t!(findings.other_format).into()));
        }
        supplies.data.retain(|kind| is_kind(&kind.ecosystem));
        supplies.data.truncate(MOST_KINDS);
        let dates = supplies.data.iter_mut().filter_map(|kind| kind.date.as_mut());
        dates.for_each(|date| *date = clean(date, MAX_NAME));
        supplies.needed = supplies.needed.map(kinds);
        supplies.missing = kinds(supplies.missing);
        Ok(supplies)
    }

    pub fn state(&self) -> State {
        match (self.ready, self.install) {
            (_, None) => State::Unusable,
            (false, Some(0)) => State::Unneeded,
            (false, Some(_)) => State::Absent,
            (true, Some(1..)) => State::Partial,
            (true, _) if self.data.iter().any(|kind| kind.old) => State::Old,
            (true, _) => State::Good,
        }
    }

    pub fn oldest(&self) -> Option<(&str, u64)> {
        let dated = self.data.iter().filter_map(|kind| Some((kind.date.as_deref()?, kind.days?)));
        dated.max_by_key(|(_, days)| *days)
    }

    pub fn remove(folder: &Path) -> Result<(), Snag> {
        ask(command(folder)?, folder, &["download", "--remove"], LIMIT).map(drop)
    }
}

fn sentence(text: &str) -> String {
    let text = clean(text, MAX_TEXT);
    let mut letters = text.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

fn older() -> Snag {
    Snag::Failed(t!(supplies.older).into())
}

pub fn fetch(
    folder: &Path,
    kinds: &[String],
    stop: &Arc<AtomicBool>,
    tell: impl FnMut(Progress),
) -> Result<(), Fault> {
    let command = command(folder).map_err(|snag| Fault::Failed(snag.to_string()))?;
    fetch_with(command, folder, kinds, stop, tell)
}

fn fetch_with(
    mut command: Command,
    folder: &Path,
    kinds: &[String],
    stop: &Arc<AtomicBool>,
    mut tell: impl FnMut(Progress),
) -> Result<(), Fault> {
    let failed = |e: io::Error| Fault::Failed(clean(&e.to_string(), MAX_TEXT));
    let odd = || Fault::Failed(t!(findings.other_format).into());
    command.args(["download", "--format", "json"]).args(kinds).current_dir(folder);
    command.env("LC_ALL", review::locale());
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    own_group(&mut command);
    let mut child = command.spawn().map_err(failed)?;
    let group = Group::of(Some(child.id()));
    let mut input = child.stdin.take();
    let events = events(&mut child);
    let mut ending = None;
    let mut result = None;
    loop {
        if stop.load(Ordering::Relaxed) && input.take().is_some() {
            ending = Some(Instant::now());
        }
        match events.recv_timeout(PAUSE) {
            Ok(Event::Plan { total }) => tell(Progress { total, ..Progress::default() }),
            Ok(Event::Progress { what, done, total }) => {
                tell(Progress { what: clean(&what, MAX_NAME), done, total });
            }
            Ok(Event::Done) => result = Some(Ok(())),
            Ok(Event::Error { kind, .. }) if kind == "stopped" => {
                result = Some(Err(Fault::Stopped))
            }
            Ok(Event::Error { text, .. }) => {
                result = Some(Err(Fault::Failed(sentence(&text))));
            }
            Ok(Event::Other) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if child.try_wait().map_err(failed)?.is_some() {
                    group.ended();
                    break;
                }
                thread::sleep(PAUSE);
            }
        }
        if ending.is_some_and(|since| since.elapsed() > FAREWELL) {
            drop(group);
            child.wait().map_err(failed)?;
            break;
        }
    }
    let stopped = stop.load(Ordering::Relaxed);
    result.unwrap_or_else(|| Err(if stopped { Fault::Stopped } else { odd() }))
}

fn events(child: &mut Child) -> mpsc::Receiver<Event> {
    let (sender, receiver) = mpsc::channel();
    let output = child.stdout.take();
    thread::spawn(move || {
        let mut output = BufReader::new(output?);
        loop {
            let mut line = Vec::new();
            let read = output.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line).ok()?;
            if read == 0 {
                return None::<()>;
            }
            let event = serde_json::from_slice(&line).unwrap_or(Event::Other);
            sender.send(event).ok()?;
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"format":1,"folder":"/x","from":["a"],"ready":true,
        "scanner":{"name":"OSV-Scanner","version":"2.8.1","ready":true,"detail":null,"download":9},
        "data":[
            {"ecosystem":"npm","ready":true,"size":5,"date":"2026-12-26","days":1,"old":false},
            {"ecosystem":"Go","ready":true,"size":5,"date":"2026-11-01","days":56,"old":true},
            {"ecosystem":"--remove","ready":false,"size":null,"date":null,"days":null,"old":false}],
        "needed":["npm"],"missing":[],"install":0,"update":10,"size":19}"#;

    fn with(changes: &[(&str, serde_json::Value)]) -> Supplies {
        let mut answer: serde_json::Value = serde_json::from_str(ANSWER).unwrap();
        for (key, value) in changes {
            answer[*key] = value.clone();
        }
        Supplies::parse(answer.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn what_is_downloaded_is_understood() {
        use serde_json::json;
        let supplies = with(&[]);
        assert_eq!((supplies.data.len(), supplies.oldest()), (2, Some(("2026-11-01", 56))));
        assert_eq!(supplies.state(), State::Old);
        for (changes, state) in [
            (&[("data", json!([]))][..], State::Good),
            (&[("install", json!(7)), ("missing", json!(["npm", "--x"]))], State::Partial),
            (&[("ready", json!(false)), ("install", json!(7))], State::Absent),
            (&[("ready", json!(false))], State::Unneeded),
            (&[("install", json!(null))], State::Unusable),
        ] {
            assert_eq!(with(changes).state(), state, "{changes:?}");
        }
        assert_eq!(with(&[("missing", json!(["npm", "--x"]))]).missing, ["npm"]);
    }

    #[test]
    fn an_older_stardome_is_told() {
        for answer in [r#"{"format":1,"data":[],"scanner":{}}"#, "", "[]"] {
            assert_eq!(Supplies::parse(answer.as_bytes()), Err(older()), "{answer}");
        }
        let newer = ANSWER.replacen("\"format\":1", "\"format\":2", 1);
        let newer = Supplies::parse(newer.as_bytes());
        assert!(matches!(&newer, Err(snag) if *snag != older()), "{newer:?}");
    }

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [(0, "1 MB"), (67_131_104, "68 MB"), (225_000_000, "225 MB")] {
            assert_eq!(megabytes(bytes), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_download_is_followed_and_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let run = |body: &str, stop_at: u64| {
            let mut command = Command::new("sh");
            command.args(["-c", body, "stardome"]);
            let stop = Arc::new(AtomicBool::new(false));
            let mut told = vec![];
            let kinds = ["npm".to_owned()];
            let done = fetch_with(command, dir.path(), &kinds, &stop, |progress| {
                stop.store(progress.done >= stop_at, Ordering::Relaxed);
                told.push((progress.what.clone(), progress.done, progress.total));
            });
            (done, told)
        };
        let progress = r#"echo '{"event":"progress","what":"npm","done":4,"total":9}'"#;
        let begin = format!(
            r#"echo "$*" > asked; echo '{{"event":"plan","total":9}}'; echo '{{"event":"new"}}'; {progress}"#
        );
        let (done, told) = run(&format!("{begin}; echo '{{\"event\":\"done\"}}'"), 10);
        assert_eq!(done, Ok(()));
        assert_eq!(told, [(String::new(), 0, 9), ("npm".to_owned(), 4, 9)]);
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        assert_eq!(asked.trim(), "download --format json npm");

        let end =
            r#"cat > /dev/null; echo '{"event":"error","kind":"stopped","text":"x"}'; exit 2"#;
        assert_eq!(run(&format!("{begin}; {end}"), 4).0, Err(Fault::Stopped));
        let start = Instant::now();
        assert_eq!(run(&format!("{begin}; exec sleep 60"), 4).0, Err(Fault::Stopped));
        assert!(start.elapsed() < Duration::from_secs(30));

        let error = r#"echo '{"event":"error","kind":"connection","text":"no net"}'; exit 2"#;
        assert_eq!(run(error, 10).0, Err(Fault::Failed("No net".into())));
        assert!(matches!(run("exit 2", 10).0, Err(Fault::Failed(text)) if !text.is_empty()));
    }
}
