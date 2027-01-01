use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use gpui::{App, Context, Entity, EventEmitter, Global, Task, prelude::*};
use stardust_core::{SessionId, Worktree};
use stardust_texts::t;

use super::act;
use crate::{
    files::Root,
    fixes::{path_of, request},
    footprint::{Coverage, Footprint, Ledger, Whose},
    git,
    model::{Changes, Gate, Model, NodeKey},
    record::{self, Job, Outcome, Record, Records},
    review::{self, Author, Level, Past, Review, Since, Trouble},
    settings::Settings,
    talk::{Session, SessionStatus},
    text::{Live, now_ms},
};

const JUST_NOW: u64 = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    Session(SessionId),
    Folder(Root),
    Gate(NodeKey),
}

pub struct Reviewed(pub About);

struct Ask {
    about: About,
    folder: PathBuf,
    base: String,
    commit: Option<String>,
    again: bool,
    told: bool,
}

struct Running {
    ask: Ask,
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

struct Turn {
    _reading: Task<()>,
    over: bool,
}

pub struct Seen {
    pub review: Result<Arc<Review>, Trouble>,
    pub coverage: Coverage,
    pub old: bool,
    pub blocks: usize,
    pub of_session: bool,
}

impl Seen {
    pub fn found(&self) -> usize {
        self.review.as_ref().map_or(0, |review| review.findings.len())
    }

    pub fn finished(&self) -> bool {
        self.review.as_ref().is_ok_and(|review| review.whole) && !self.coverage.excludes
    }

    fn compared(&self) -> Option<&Since> {
        self.review.as_ref().ok().filter(|_| !self.old)?.since.as_ref()
    }

    fn unclear(&self) -> usize {
        self.compared().map_or(0, |since| since.unclear.len())
    }

    pub fn settled(&self) -> bool {
        self.finished() && self.unclear() == 0
    }

    pub fn matters(&self) -> bool {
        self.found() > 0 || !self.settled()
    }

    pub fn since(&self) -> Option<String> {
        let (since, review) = (self.compared()?, self.review.as_ref().ok()?);
        let (gone, unclear) = (since.gone.len(), since.unclear.len());
        let (left, new) = (review.known(true), review.known(false));
        let parts = [
            (gone, t!(reviews.one_solved), t!(reviews.solved, n = gone)),
            (left, t!(reviews.one_left), t!(reviews.left, n = left)),
            (new, t!(reviews.one_new), t!(reviews.new, n = new)),
            (unclear, t!(reviews.one_unclear), t!(reviews.unclear, n = unclear)),
        ];
        let parts = parts.into_iter().filter_map(|(n, one, many)| match n {
            0 => None,
            1 => Some(one.to_owned()),
            _ => Some(many),
        });
        let parts = parts.collect::<Vec<_>>().join(", ");
        (!parts.is_empty()).then(|| t!(reviews.since, parts = parts))
    }

    pub fn doubts(&self) -> Vec<String> {
        let unclear = self.compared().into_iter().flat_map(|since| &since.unclear);
        let doubt = |past: &Past| {
            t!(reviews.doubt, name = past.name(), path = path_of(&past.path), reason = past.reason)
        };
        unclear.map(doubt).collect()
    }

    pub fn solved(&self) -> Vec<String> {
        let gone = self.compared().into_iter().flat_map(|since| &since.gone);
        let one = |past: &Past| t!(reviews.gone, name = past.name(), path = path_of(&past.path));
        gone.map(one).collect()
    }

    pub fn covers(&self) -> Vec<String> {
        let Coverage { apart, before, both, unsure, together, excludes, ignores } = self.coverage;
        let some = |on: bool, text: &str| on.then(|| text.to_owned());
        let count = |n: usize, one: &str, many: String| match n {
            0 => None,
            1 => Some(one.to_owned()),
            _ => Some(many),
        };
        let more = self.review.as_ref().map_or(0, |review| review.more);
        let left_out = self.review.as_ref().map_or(0, |review| review.left_out);
        let partial = self.compared().is_some_and(|since| since.partial);
        [
            some(self.old, t!(reviews.old)),
            count(more, t!(reviews.one_more), t!(reviews.more, n = more)),
            count(left_out, t!(reviews.one_left_out), t!(findings.left_out, n = left_out)),
            some(partial, t!(reviews.partial)),
            some(excludes, t!(reviews.excludes)),
            some(ignores && !excludes, t!(reviews.ignores)),
            some(unsure, t!(reviews.unsure)),
            some(together, if apart { t!(reviews.together_apart) } else { t!(reviews.together) }),
            count(before, t!(reviews.one_before), t!(reviews.before, n = before)),
            count(both, t!(reviews.one_both), t!(reviews.both, n = both)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

fn blocking(outcome: &Outcome, review: &Result<Review, Trouble>) -> usize {
    let findings = review.iter().flat_map(|review| &review.findings);
    findings.filter(|finding| outcome.chosen && finding.blocks).count()
}

fn at_gate(outcome: &Outcome, least: Level) -> Seen {
    let review = outcome.review();
    let blocks = blocking(outcome, &review);
    let review = review.map(|review| Arc::new(review.from(least)));
    Seen { review, coverage: Coverage::default(), old: outcome.old, blocks, of_session: false }
}

pub fn told(seen: &Seen) -> String {
    match (&seen.review, seen.found()) {
        (Err(trouble), _) => trouble.to_string(),
        (Ok(_), 0) if seen.finished() => t!(reviews.none).to_owned(),
        (Ok(_), 0) => t!(reviews.part).to_owned(),
        (Ok(_), 1) if seen.of_session => t!(reviews.one).to_owned(),
        (Ok(_), n) if seen.of_session => t!(reviews.count, n = n),
        (Ok(_), 1) => t!(reviews.one_here).to_owned(),
        (Ok(_), n) => t!(reviews.count_here, n = n),
    }
}

#[derive(Clone, Debug)]
pub struct Setup {
    pub program: Option<PathBuf>,
    pub on: bool,
    pub auto: bool,
    pub least: Level,
    pub in_code: bool,
    pub place: Option<PathBuf>,
}

impl Setup {
    fn program(&self, folder: Option<&Path>) -> Option<PathBuf> {
        match &self.program {
            Some(program) => Some(program.clone()).filter(|program| program.is_file()),
            None => review::program(folder),
        }
    }

    fn load() -> Self {
        let settings = Settings::load();
        let place = || Some(stardust_system::state().ok()?.join("reviews"));
        Self {
            program: None,
            on: settings.findings,
            auto: !settings.finish_review_off,
            least: settings.findings_from,
            in_code: !settings.findings_off_code,
            place: if cfg!(test) { None } else { place() },
        }
    }
}

pub struct Reviews {
    model: Entity<Model>,
    setup: Setup,
    installed: bool,
    records: HashMap<SessionId, Record>,
    seen: HashMap<SessionId, Arc<Seen>>,
    writer: Records,
    working: HashMap<SessionId, bool>,
    turns: HashMap<SessionId, Turn>,
    looking: HashMap<SessionId, Task<()>>,
    queue: VecDeque<Ask>,
    running: Option<Running>,
    folders: HashMap<Root, Arc<Outcome>>,
    gates: HashMap<NodeKey, Passed>,
}

struct Passed {
    commit: String,
    outcome: Arc<Outcome>,
    seen: Arc<Seen>,
}

struct Shared(Entity<Reviews>);

impl Global for Shared {}

impl EventEmitter<Reviewed> for Reviews {}

pub fn reviews(model: &Entity<Model>, cx: &mut App) -> Entity<Reviews> {
    if let Some(Shared(reviews)) = cx.try_global() {
        return reviews.clone();
    }
    start(model, Setup::load(), cx)
}

pub fn start(model: &Entity<Model>, setup: Setup, cx: &mut App) -> Entity<Reviews> {
    let new = cx.new(|cx| Reviews::new(model.clone(), setup, cx));
    cx.set_global(Shared(new.clone()));
    new
}

fn is_working(session: &Session) -> bool {
    session.status == SessionStatus::Working
}

impl Reviews {
    fn new(model: Entity<Model>, setup: Setup, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&model, |this, _, changes, cx| {
            if changes.intersects(Changes::SESSIONS) {
                this.follow(cx);
            }
            if changes.intersects(Changes::VIEW) {
                this.look_open(cx);
            }
            if changes.intersects(Changes::VIEW | Changes::JOBS | Changes::DIFF) {
                this.meet_gate(cx);
            }
        })
        .detach();
        let records = setup.place.as_deref().map(record::read).unwrap_or_default();
        let mut this = Self {
            model,
            installed: false,
            records: records.into_iter().collect(),
            seen: HashMap::new(),
            writer: Records::new(setup.place.clone()),
            setup,
            working: HashMap::new(),
            turns: HashMap::new(),
            looking: HashMap::new(),
            queue: VecDeque::new(),
            running: None,
            folders: HashMap::new(),
            gates: HashMap::new(),
        };
        this.find_program();
        let known: Vec<_> = this.records.keys().copied().collect();
        known.into_iter().for_each(|id| this.see(id, cx));
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| {
                this.offer(cx);
                this.follow(cx);
            });
        })
        .detach();
        this
    }

    pub fn halt(&mut self) {
        self.cancel(|_| true);
    }

    fn find_program(&mut self) {
        self.installed = self.setup.on && self.setup.program(None).is_some();
    }

    fn offer(&self, cx: &mut Context<Self>) {
        let on = self.installed;
        if self.model.read(cx).reviewed != on {
            act(&self.model, cx, |m| m.offer_reviews(on));
        }
    }

    pub fn is_on(&mut self, cx: &mut Context<Self>) -> bool {
        let before = self.installed;
        self.find_program();
        if self.installed != before {
            self.arrange(cx);
        }
        self.installed
    }

    pub fn set_up(&mut self, cx: &mut Context<Self>) {
        let Settings { findings, finish_review_off, findings_from, findings_off_code, .. } =
            Settings::load();
        self.setup = Setup {
            on: findings,
            auto: !finish_review_off,
            least: findings_from,
            in_code: !findings_off_code,
            ..self.setup.clone()
        };
        self.arrange(cx);
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.find_program();
        if !self.installed {
            self.cancel(|_| true);
        } else if !self.setup.auto {
            self.cancel(|ask| !matches!(ask.about, About::Folder(_)) && !ask.told);
        }
        let known: Vec<_> = self.records.keys().copied().collect();
        known.into_iter().for_each(|id| self.see(id, cx));
        let least = self.setup.least;
        for passed in self.gates.values_mut() {
            passed.seen = Arc::new(at_gate(&passed.outcome, least));
        }
        self.offer(cx);
        self.follow(cx);
        self.meet_gate(cx);
        cx.notify();
    }

    fn cancel(&mut self, gone: impl Fn(&Ask) -> bool) {
        self.queue.retain(|ask| !gone(ask));
        if let Some(Running { ask, stop, .. }) = &self.running
            && gone(ask)
        {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        if model.system.is_none() {
            return;
        }
        let sessions = model.sessions.clone();
        let there: HashSet<_> = sessions.iter().map(|session| session.id).collect();
        self.working.retain(|id, _| there.contains(id));
        let born = |id: &SessionId| sessions.iter().find(|s| s.id == *id).map(|s| s.created_at);
        let gone: Vec<_> = self
            .records
            .iter()
            .filter(|(id, record)| born(id) != Some(record.born))
            .map(|(id, _)| *id)
            .collect();
        gone.into_iter().for_each(|id| self.forget(id, cx));
        let shut: HashSet<_> = {
            let model = self.model.read(cx);
            let shut = |s: &&Session| {
                s.archived || model.worktree(s.worktree).is_none_or(|w| !w.ready && w.at_rest())
            };
            sessions.iter().filter(shut).map(|session| session.id).collect()
        };
        self.cancel(|ask| match &ask.about {
            About::Session(id) => shut.contains(id) || !there.contains(id),
            About::Folder(_) | About::Gate(_) => false,
        });
        for session in sessions {
            let now = is_working(&session);
            let before = self.working.insert(session.id, now);
            if !self.installed || shut.contains(&session.id) {
                continue;
            }
            match (before, now) {
                (None | Some(false), true) => self.begin(&session, cx),
                (Some(true), false) => self.finish(&session, cx),
                (None, false) if self.is_due(&session) => self.finish(&session, cx),
                (Some(true), true) => self.meet(&session, cx),
                _ => {}
            }
        }
    }

    fn worktree(&self, session: &Session, cx: &App) -> Option<Worktree> {
        self.model.read(cx).worktree(session.worktree).cloned()
    }

    fn is_due(&self, session: &Session) -> bool {
        let record = self.records.get(&session.id);
        record.is_some_and(|record| record.due || record.turn != session.turn.number)
    }

    fn meet(&mut self, session: &Session, cx: &App) {
        let together = self.worktree(session, cx).is_some_and(|w| w.working.len() > 1);
        if let Some(record) = self.records.get_mut(&session.id) {
            record.ledger.together |= together;
        }
    }

    fn fresh(session: &Session, worktree: &Worktree) -> Record {
        let base = if worktree.in_place { "" } else { &worktree.base };
        let ledger = Ledger::new(worktree.id, !worktree.in_place, base);
        let turn = session.turn.number;
        let born = session.created_at;
        Record { born, ledger, due: false, turn, outcome: None, by: vec![], noted: false }
    }

    fn begin(&mut self, session: &Session, cx: &mut Context<Self>) {
        let Some(worktree) = self.worktree(session, cx) else { return };
        let id = session.id;
        self.cancel(|ask| ask.folder == worktree.path);
        self.looking.remove(&id);
        let known = self.records.remove(&id).filter(|Record { ledger, .. }| {
            let moved = ledger.apart && ledger.base != worktree.base;
            ledger.worktree == worktree.id && ledger.apart != worktree.in_place && !moved
        });
        let mut record = known.unwrap_or_else(|| Self::fresh(session, &worktree));
        (record.due, record.turn) = (true, session.turn.number);
        let (ledger, since) = (record.ledger.clone(), session.turn.started_at);
        self.records.insert(id, record);
        self.meet(session, cx);
        self.see(id, cx);
        cx.notify();
        let seen = now_ms().saturating_sub(since) < JUST_NOW;
        if !seen && ledger.open {
            return;
        }
        let folder = worktree.path;
        let reading = cx.background_spawn(async move {
            if !seen {
                return None;
            }
            let base = ledger.base_for(git::commit(&folder, "HEAD").as_deref());
            let mut start = Footprint::read(&folder, &base).ok()?;
            start.doubt(&folder, since);
            Some(start)
        });
        let reading = cx.spawn(async move |this, cx| {
            let start = reading.await;
            let _ = this.update(cx, |this, cx| this.begun(id, start, cx));
        });
        self.turns.insert(id, Turn { _reading: reading, over: false });
    }

    fn begun(&mut self, id: SessionId, start: Option<Footprint>, cx: &mut Context<Self>) {
        let over = self.turns.remove(&id).is_some_and(|turn| turn.over);
        let Some(record) = self.records.get_mut(&id) else { return };
        record.ledger.begin(start);
        self.writer.save(id, record);
        if over && let Some(session) = self.model.read(cx).session(id).cloned() {
            self.finish(&session, cx);
        }
    }

    fn finish(&mut self, session: &Session, cx: &mut Context<Self>) {
        let id = session.id;
        if let Some(turn) = self.turns.get_mut(&id) {
            turn.over = true;
            return;
        }
        let Some(worktree) = self.worktree(session, cx) else { return };
        let Some(record) = self.records.get_mut(&id) else { return };
        if !record.ledger.open {
            if record.turn == session.turn.number {
                return self.renew(id, false, cx);
            }
            record.ledger.begin(None);
        }
        record.worked(session.author());
        record.turn = session.turn.number;
        let (folder, base) = (worktree.path, record.ledger.start_point());
        let reading = cx.background_spawn(async move { Footprint::read(&folder, &base).ok() });
        let reading = cx.spawn(async move |this, cx| {
            let end = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.looking.remove(&id);
                this.close(id, end, cx);
            });
        });
        self.looking.insert(id, reading);
    }

    fn close(&mut self, id: SessionId, end: Option<Footprint>, cx: &mut Context<Self>) {
        let Some(record) = self.records.get_mut(&id) else { return };
        if let Some(end) = end {
            record.ledger.close(end);
        }
        record.due = self.setup.auto;
        self.writer.save(id, record);
        self.see(id, cx);
        if self.setup.auto {
            self.ask_session(id, false, cx);
            self.ask_neighbours(id, cx);
        }
    }

    fn ask_neighbours(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(session) = model.session(id) else { return };
        let near = |one: &&Session| one.worktree == session.worktree && one.id != id;
        let waits = |one: &&Session| {
            let due = self.records.get(&one.id).is_some_and(|r| r.due && !r.ledger.open);
            due && !is_working(one) && !one.archived && !self.will_review(one.id)
        };
        let near = model.sessions.iter().filter(near).filter(waits).map(|one| one.id);
        let near: Vec<_> = near.collect();
        near.into_iter().for_each(|id| self.renew(id, false, cx));
    }

    fn ask_session(&mut self, id: SessionId, told: bool, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(session) = model.session(id) else { return };
        let Some(worktree) = model.worktree(session.worktree).filter(|w| w.ready) else { return };
        let folder = worktree.path.clone();
        let Some(record) = self.records.get(&id) else { return };
        let base = record.ledger.start_point();
        let about = About::Session(id);
        self.queue.retain(|ask| ask.about != about);
        self.queue.push_back(Ask { about, folder, base, commit: None, again: told, told });
        self.next(cx);
    }

    pub fn ask(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let Some(session) = self.model.read(cx).session(id).cloned() else { return };
        if !self.installed || is_working(&session) || self.looking.contains_key(&id) {
            return;
        }
        let Some(worktree) = self.worktree(&session, cx) else { return };
        self.records.entry(id).or_insert_with(|| {
            let mut fresh = Self::fresh(&session, &worktree);
            fresh.ledger.begin(None);
            fresh
        });
        self.renew(id, true, cx);
    }

    fn renew(&mut self, id: SessionId, told: bool, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(session) = model.session(id) else { return };
        let Some(folder) = model.worktree(session.worktree).map(|w| w.path.clone()) else { return };
        let Some(record) = self.records.get(&id) else { return };
        let base = record.ledger.start_point();
        let reading = cx.background_spawn(async move { Footprint::read(&folder, &base).ok() });
        let reading = cx.spawn(async move |this, cx| {
            let end = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.looking.remove(&id);
                if let (Some(record), Some(end)) = (this.records.get_mut(&id), end) {
                    record.ledger.renew(end);
                    record.due |= this.setup.auto && !told;
                    this.writer.save(id, record);
                }
                this.ask_session(id, told, cx);
            });
        });
        self.looking.insert(id, reading);
    }

    pub fn ask_folder(&mut self, root: &Root, base: &str, again: bool, cx: &mut Context<Self>) {
        if !self.installed {
            return;
        }
        let about = About::Folder(root.clone());
        self.queue.retain(|ask| ask.about != about);
        let (folder, base) = (root.path().to_owned(), base.to_owned());
        self.queue.push_front(Ask { about, folder, base, commit: None, again, told: false });
        self.next(cx);
    }

    fn meet_gate(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let jobs: HashSet<_> = model.jobs.iter().map(|job| job.id).collect();
        self.gates.retain(|(job, _), _| jobs.contains(job));
        let Some(gate) = model.gate() else { return };
        let read = matches!(&model.diff, Some(diff) if diff.commit == gate.commit);
        let known = self.gates.get(&gate.key).is_some_and(|known| known.commit == gate.commit);
        if self.setup.auto && read && !known && !self.is_reviewing_gate(&gate) {
            self.ask_gate(false, cx);
        }
    }

    pub fn ask_gate(&mut self, told: bool, cx: &mut Context<Self>) {
        let Some(gate) = self.model.read(cx).gate().filter(|_| self.installed) else { return };
        let Gate { key, commit, base, folder } = gate;
        let about = About::Gate(key);
        self.cancel(|ask| ask.about == about);
        let commit = Some(commit);
        self.queue.push_front(Ask { about, folder, base, commit, again: told, told });
        self.next(cx);
    }

    pub fn of_gate(&self, gate: &Gate) -> Option<Arc<Seen>> {
        let passed = self.gates.get(&gate.key).filter(|_| self.installed)?;
        (passed.commit == gate.commit).then(|| passed.seen.clone())
    }

    pub fn is_reviewing_gate(&self, gate: &Gate) -> bool {
        let live = self.running.iter().filter(|running| !running.stop.load(Ordering::Relaxed));
        let mut all = live.map(|running| &running.ask).chain(&self.queue);
        all.any(|ask| {
            let here = matches!(&ask.about, About::Gate(key) if *key == gate.key);
            here && ask.commit.as_ref() == Some(&gate.commit)
        })
    }

    pub fn installed(&self) -> bool {
        self.installed
    }

    pub fn in_code(&self) -> bool {
        self.setup.in_code
    }

    pub fn leave_folder(&mut self, root: &Root) {
        self.cancel(|ask| matches!(&ask.about, About::Folder(folder) if folder == root));
    }

    pub fn is_reviewing(&self, id: SessionId) -> bool {
        let about = About::Session(id);
        self.running.iter().map(|running| &running.ask).chain(&self.queue).any(|a| a.about == about)
    }

    fn will_review(&self, id: SessionId) -> bool {
        let stopping = self.running.as_ref().is_some_and(|one| one.stop.load(Ordering::Relaxed));
        let about = About::Session(id);
        self.queue.iter().any(|ask| ask.about == about) || !stopping && self.is_reviewing(id)
    }

    fn authors(&self, ask: &Ask, cx: &App) -> Vec<(Author, Option<String>)> {
        let model = self.model.read(cx);
        let one = match &ask.about {
            About::Gate((job, node)) => {
                let job = model.jobs.iter().find(|one| one.id == *job);
                let author = job.and_then(|job| Author::before(job, node));
                return author.map(|author| (author, None)).into_iter().collect();
            }
            About::Session(id) => Some(*id),
            About::Folder(_) => None,
        };
        let is_here = |session: &&Session| {
            let there = model.worktree(session.worktree).is_some_and(|w| w.path == ask.folder);
            there && one.is_none_or(|id| id == session.id)
        };
        let sure = |session: &Session| {
            let record = self.records.get(&session.id)?;
            Some((Author::common(&record.by)?, Some(record.ledger.only_mine()?)))
        };
        model.sessions.iter().filter(is_here).filter_map(sure).collect()
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(ask) = self.queue.pop_front() else { return };
        let Some(program) = self.setup.program(Some(&ask.folder)) else {
            self.find_program();
            self.offer(cx);
            self.queue.clear();
            return cx.notify();
        };
        let of_sessions = self.records.values().filter_map(|record| record.outcome.clone());
        let known = of_sessions.chain(self.folders.values().cloned());
        let job = Job {
            program,
            folder: ask.folder.clone(),
            base: ask.base.clone(),
            commit: ask.commit.clone(),
            last: match &ask.about {
                About::Session(id) => {
                    self.records.get(id).and_then(|record| record.outcome.clone())
                }
                About::Folder(_) | About::Gate(_) => None,
            },
            known: if ask.again { vec![] } else { known.collect() },
            by: self.authors(&ask, cx),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, told) = async_channel::bounded(1);
        thread::spawn({
            let stop = stop.clone();
            move || {
                let _ = tell.send_blocking(job.run(&stop));
            }
        });
        let task = cx.spawn(async move |this, cx| {
            let outcome = told.recv().await.ok();
            let _ = this.update(cx, |this, cx| this.done(outcome, cx));
        });
        self.running = Some(Running { ask, stop, _task: task });
        cx.notify();
    }

    fn done(&mut self, outcome: Option<Arc<Outcome>>, cx: &mut Context<Self>) {
        let Some(Running { ask, stop, .. }) = self.running.take() else { return };
        if let Some(outcome) = outcome.filter(|_| !stop.load(Ordering::Relaxed)) {
            match &ask.about {
                About::Session(id) => {
                    if let Some(record) = self.records.get_mut(id) {
                        record.noted |= outcome.answer.is_ok();
                        (record.due, record.outcome) = (false, Some(outcome));
                        self.writer.save(*id, record);
                    }
                    self.see(*id, cx);
                    if ask.told {
                        self.tell(*id, cx);
                    }
                }
                About::Folder(root) => drop(self.folders.insert(root.clone(), outcome)),
                About::Gate(key) => {
                    let seen = Arc::new(at_gate(&outcome, self.setup.least));
                    let commit = ask.commit.clone().unwrap_or_default();
                    self.gates.insert(key.clone(), Passed { commit, outcome, seen });
                }
            }
            cx.emit(Reviewed(ask.about));
        }
        self.next(cx);
        cx.notify();
    }

    fn tell(&self, id: SessionId, cx: &mut Context<Self>) {
        let Some(seen) = self.seen.get(&id).cloned() else { return };
        let failed = seen.review.is_err();
        let text = Live::new(move || told(&seen));
        act(&self.model, cx, |m| if failed { m.fail(text) } else { m.inform(text) });
    }

    fn see(&mut self, id: SessionId, cx: &App) {
        self.seen.remove(&id);
        let Some(record) = self.records.get(&id).filter(|_| self.installed) else { return };
        let Some(outcome) = &record.outcome else { return };
        let model = self.model.read(cx);
        let session = model.session(id);
        let alone = session.is_none_or(|session| model.sharing(session) == 0);
        let working = session.is_some_and(is_working);
        let ledger = &record.ledger;
        let review = outcome.review();
        let review = review.map(|r| r.only(|path| ledger.whose(path, alone) != Whose::Before));
        let blocks = blocking(outcome, &review);
        let review = review.map(|review| Arc::new(review.from(self.setup.least)));
        let findings = review.iter().flat_map(|review| &review.findings);
        let coverage = ledger.coverage(findings.map(|finding| finding.path.as_path()), alone);
        let old = outcome.old || working;
        let seen = Seen { review, coverage, old, blocks, of_session: true };
        self.seen.insert(id, Arc::new(seen));
    }

    pub fn of(&self, id: SessionId) -> Option<Arc<Seen>> {
        self.seen.get(&id).cloned()
    }

    pub fn to_fix(&self, id: SessionId) -> Option<String> {
        let seen = self.seen.get(&id).filter(|seen| seen.found() > 0)?;
        Some(request(seen.review.as_ref().ok()?.findings.iter()))
    }

    pub fn in_folder(&self, root: &Root) -> Option<Result<Arc<Review>, Trouble>> {
        let review = self.folders.get(root)?.review();
        Some(review.map(|review| Arc::new(review.from(self.setup.least))))
    }

    pub fn look_open(&mut self, cx: &mut Context<Self>) {
        self.is_on(cx);
        let open = self.model.read(cx).open_one().map(|(session, _)| session.id);
        if let Some(id) = open {
            self.look(id, cx);
        }
    }

    pub fn look(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(session) = model.session(id).filter(|session| !is_working(session)) else {
            return;
        };
        let Some(worktree) = model.worktree(session.worktree).filter(|w| w.ready) else { return };
        let Some(outcome) = self.records.get(&id).and_then(|record| record.outcome.clone()) else {
            return;
        };
        if !self.installed || self.looking.contains_key(&id) || self.is_reviewing(id) {
            return;
        }
        let folder = worktree.path.clone();
        let reading = cx.background_spawn(async move {
            let now = Footprint::read(&folder, &outcome.base).ok()?;
            Some(!outcome.is_of(&now))
        });
        let reading = cx.spawn(async move |this, cx| {
            let old = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.looking.remove(&id);
                if let Some(old) = old {
                    this.age(id, old, cx);
                }
            });
        });
        self.looking.insert(id, reading);
    }

    fn age(&mut self, id: SessionId, old: bool, cx: &mut Context<Self>) {
        let Some(record) = self.records.get_mut(&id) else { return };
        let Some(outcome) = record.outcome.as_mut().filter(|outcome| outcome.old != old) else {
            return;
        };
        Arc::make_mut(outcome).old = old;
        self.writer.save(id, record);
        self.see(id, cx);
        cx.emit(Reviewed(About::Session(id)));
        cx.notify();
    }

    fn forget(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.cancel(|ask| ask.about == About::Session(id));
        self.records.remove(&id);
        self.seen.remove(&id);
        self.turns.remove(&id);
        self.looking.remove(&id);
        self.writer.forget(id);
        cx.notify();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
