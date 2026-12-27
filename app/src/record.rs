use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{Sender, channel},
    },
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use stardust_core::SessionId;
use stardust_system::files;
use stardust_texts::t;

use crate::{
    footprint::{Footprint, Ledger},
    git::{self, Listed},
    history::{self, Author},
    review::{Busy, LIMIT, Review, Trouble},
    rules,
    settings::write,
    text::now_ms,
};

const LONGEST: u64 = 8 * 1024 * 1024;
const LONGEST_ANSWER: usize = 1024 * 1024;
const SHORT: Duration = Duration::from_secs(20);
const DAY: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Earlier {
    print: String,
    base: String,
    answer: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub base: String,
    print: String,
    program: String,
    at: u64,
    pub answer: Result<String, Trouble>,
    pub old: bool,
    #[serde(default)]
    pub chosen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<Arc<Earlier>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub born: u64,
    pub ledger: Ledger,
    pub due: bool,
    pub turn: u32,
    pub outcome: Option<Arc<Outcome>>,
    #[serde(default)]
    pub by: Vec<Author>,
    #[serde(default)]
    pub noted: bool,
}

pub struct Job {
    pub program: PathBuf,
    pub folder: PathBuf,
    pub base: String,
    pub commit: Option<String>,
    pub known: Vec<Arc<Outcome>>,
    pub last: Option<Arc<Outcome>>,
    pub by: Vec<(Author, Option<String>)>,
}

#[derive(Deserialize)]
struct Chosen {
    file: String,
    default: Option<Personal>,
}

#[derive(Deserialize)]
struct Personal {
    exists: bool,
}

fn has_rules(program: &Path, folder: &Path, base: &str) -> bool {
    let told = rules::ask(Command::new(program), folder, &["settings"], SHORT);
    let Ok(Chosen { file, default }) = told.and_then(|told| rules::told(&told)) else {
        return false;
    };
    default.is_some_and(|personal| personal.exists) || git::has(folder, base, &file)
}

fn is_at(folder: &Path, commit: &str) -> bool {
    Listed::read(folder, commit).is_ok_and(|listed| listed.changed.is_empty())
}

fn mark_of(program: &Path) -> String {
    let stamp = fs::metadata(program).map(|meta| files::stamp(&meta)).unwrap_or_default();
    format!("{} {stamp:?}", program.display())
}

impl Outcome {
    pub fn review(&self) -> Result<Review, Trouble> {
        self.answer
            .as_ref()
            .map_err(Trouble::clone)
            .and_then(|answer| Review::told(answer.as_bytes(), &self.base))
            .map(|review| if self.since.is_some() { review } else { review.alone() })
    }

    fn as_earlier(&self) -> Option<Arc<Earlier>> {
        let answer = self.answer.as_ref().ok().filter(|answer| answer.len() <= LONGEST_ANSWER)?;
        let found = self.review().is_ok_and(|review| !review.findings.is_empty());
        found.then(|| {
            let (print, base) = (self.print.clone(), self.base.clone());
            Arc::new(Earlier { print, base, answer: answer.clone() })
        })
    }

    pub fn is_of(&self, now: &Footprint) -> bool {
        self.print == now.digest()
    }

    fn serves(&self, job: &Job, now: &Footprint, program: &str) -> bool {
        let recent = now_ms().saturating_sub(self.at) < DAY;
        let same = self.base == job.base && self.program == program;
        same && recent && self.answer.is_ok() && self.is_of(now)
    }
}

impl Record {
    pub fn worked(&mut self, author: Author) {
        if std::mem::take(&mut self.noted) {
            self.by.clear();
        }
        if !self.by.contains(&author) {
            self.by.push(author);
        }
    }
}

impl Job {
    fn earlier(&self, now: &Footprint) -> Option<Arc<Earlier>> {
        let last = self.last.as_ref()?;
        let earlier = match last.answer.is_ok() && !last.is_of(now) {
            true => last.as_earlier(),
            false => last.since.clone(),
        };
        earlier.filter(|earlier| earlier.base == self.base)
    }

    fn author(&self, before: Option<&Footprint>) -> Option<Author> {
        let now = before.map(Footprint::digest);
        let is_now = |print: &&(Author, Option<String>)| print.1.is_none() || print.1 == now;
        let by: Vec<_> = self.by.iter().filter(is_now).map(|(author, _)| author.clone()).collect();
        Author::common(&by)
    }

    pub fn run(mut self, stop: &AtomicBool) -> Arc<Outcome> {
        self.base = git::commit(&self.folder, &self.base).unwrap_or(self.base);
        let program = mark_of(&self.program);
        if self.commit.as_ref().is_some_and(|commit| !is_at(&self.folder, commit)) {
            let answer = Err(Trouble::Failed(t!(reviews.moved).into()));
            let (print, at) = (String::new(), now_ms());
            let (base, old, chosen, since) = (self.base, false, false, None);
            return Arc::new(Outcome { base, print, program, at, answer, old, chosen, since });
        }
        let before = Footprint::read(&self.folder, &self.base).ok();
        let since = before.as_ref().and_then(|before| self.earlier(before));
        let compares = |one: &Outcome| self.last.is_none() || one.since == since;
        if let Some(before) = &before
            && let Some(known) =
                self.known.iter().find(|one| compares(one) && one.serves(&self, before, &program))
        {
            return Arc::new(Outcome { old: false, since, ..Outcome::clone(known) });
        }
        let mut blocks = false;
        let by = self.author(before.as_ref());
        let asks = by.is_some() || since.is_some();
        let offers = if asks { history::offers(&self.program) } else { Default::default() };
        let by = by.filter(|_| offers.history).map(|author| author.words()).unwrap_or_default();
        let earlier = since.as_ref().filter(|_| offers.earlier).map(|one| one.answer.as_str());
        let answer =
            Review::ask(&self.program, &self.folder, &self.base, &by, earlier, LIMIT, stop);
        let answer = answer.and_then(|answer| {
            let review = Review::told(&answer, &self.base)?;
            blocks = review.findings.iter().any(|finding| finding.blocks);
            String::from_utf8(answer).map_err(|_| Trouble::OtherFormat)
        });
        let chosen = blocks && has_rules(&self.program, &self.folder, &self.base);
        let after = before.as_ref().and_then(|_| Footprint::read(&self.folder, &self.base).ok());
        let print = before.as_ref().map(Footprint::digest).unwrap_or_default();
        let old = before.is_some() && after.is_none_or(|after| after.digest() != print);
        let at = now_ms();
        Arc::new(Outcome { base: self.base, print, program, at, answer, old, chosen, since })
    }
}

enum Write {
    Save(SessionId, Box<Record>),
    Forget(SessionId),
}

pub struct Records(Option<Sender<(Busy, Write)>>);

fn file(folder: &Path, session: SessionId) -> PathBuf {
    folder.join(format!("{}.json", session.0))
}

pub fn read(folder: &Path) -> Vec<(SessionId, Record)> {
    let one = |path: PathBuf| {
        let id = path.file_stem()?.to_str()?.parse().ok()?;
        let small = path.extension()? == "json" && fs::metadata(&path).ok()?.len() <= LONGEST;
        let text = small.then(|| fs::read_to_string(&path).ok()).flatten()?;
        Some((SessionId(id), serde_json::from_str(&text).ok()?))
    };
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter_map(|entry| one(entry.path())).collect()
}

impl Records {
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self(folder.map(|folder| {
            let (send, writes) = channel::<(Busy, Write)>();
            thread::spawn(move || {
                let _ = files::private_folder(&folder);
                for (_busy, what) in writes {
                    let (id, saved) = match &what {
                        Write::Save(id, record) => (*id, write(&file(&folder, *id), record)),
                        Write::Forget(id) => (*id, fs::remove_file(file(&folder, *id))),
                    };
                    if let Err(e) = saved {
                        eprintln!("{id}: {e}");
                    }
                }
            });
            send
        }))
    }

    pub fn save(&self, session: SessionId, record: &Record) {
        let mut record = record.clone();
        let long = |one: &Arc<Outcome>| {
            one.answer.as_ref().is_ok_and(|answer| answer.len() > LONGEST_ANSWER)
        };
        if record.outcome.take_if(|one| long(one)).is_some() {
            record.due = true;
        }
        self.tell(Write::Save(session, Box::new(record)));
    }

    pub fn forget(&self, session: SessionId) {
        self.tell(Write::Forget(session));
    }

    fn tell(&self, what: Write) {
        if let Some(writer) = &self.0 {
            let _ = writer.send((Busy::new(), what));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn only_rules_that_someone_has_chosen_block() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=a", "-c", "user.email=a@a"];
            let mut command = Command::new("git");
            let done = command.arg("-C").arg(dir.path()).args(who).args(args).status().unwrap();
            assert!(done.success(), "{args:?}");
        };
        let program = dir.path().join("program");
        let answers = |answer: &str| {
            fs::write(&program, format!("#!/bin/sh\necho '{answer}'\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "x"]);
        fs::write(dir.path().join("rules.toml"), "").unwrap();
        let has = |base: &str| has_rules(&program, dir.path(), base);
        answers(r#"{"file": "rules.toml"}"#);
        assert!(!has("HEAD"), "las que ha escrito el agente no cuentan");
        git(&["add", "rules.toml"]);
        git(&["commit", "-q", "-m", "x"]);
        assert!(has("HEAD") && !has("HEAD~1"));
        answers(r#"{"file": "rules.toml", "default": {"exists": true}}"#);
        assert!(has("HEAD~1"), "las de la persona valen en todos los proyectos");
        answers("no");
        assert!(!has("HEAD"));
    }
}
