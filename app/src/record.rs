use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{Sender, channel},
    },
    thread,
};

use serde::{Deserialize, Serialize};
use stardust_core::SessionId;
use stardust_system::files;

use crate::{
    footprint::{Footprint, Ledger},
    git,
    review::{Busy, LIMIT, Review, Trouble},
    settings::write,
    text::now_ms,
};

const LONGEST: u64 = 8 * 1024 * 1024;
const LONGEST_ANSWER: usize = 1024 * 1024;
const DAY: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub base: String,
    print: String,
    program: String,
    at: u64,
    pub answer: Result<String, Trouble>,
    pub old: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub born: u64,
    pub ledger: Ledger,
    pub due: bool,
    pub turn: u32,
    pub outcome: Option<Arc<Outcome>>,
}

pub struct Job {
    pub program: PathBuf,
    pub folder: PathBuf,
    pub base: String,
    pub known: Vec<Arc<Outcome>>,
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

impl Job {
    pub fn run(mut self, stop: &AtomicBool) -> Arc<Outcome> {
        self.base = git::commit(&self.folder, &self.base).unwrap_or(self.base);
        let program = mark_of(&self.program);
        let before = Footprint::read(&self.folder, &self.base).ok();
        if let Some(before) = &before
            && let Some(known) = self.known.iter().find(|one| one.serves(&self, before, &program))
        {
            return Arc::new(Outcome { old: false, ..Outcome::clone(known) });
        }
        let answer = Review::ask(&self.program, &self.folder, &self.base, LIMIT, stop);
        let answer = answer.and_then(|answer| {
            Review::told(&answer, &self.base)?;
            String::from_utf8(answer).map_err(|_| Trouble::OtherFormat)
        });
        let after = before.as_ref().and_then(|_| Footprint::read(&self.folder, &self.base).ok());
        let print = before.as_ref().map(Footprint::digest).unwrap_or_default();
        let old = before.is_some() && after.is_none_or(|after| after.digest() != print);
        Arc::new(Outcome { base: self.base, print, program, at: now_ms(), answer, old })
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
