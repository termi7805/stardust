use sha2::{Digest, Sha256};
use stardust_core::{
    external::{Denied, Entrance, Told, known},
    run::{Abilities, Order, Refused, Rejected, Run, RunId, Transcript},
};
use subtle::ConstantTimeEq;
use tokio::sync::oneshot;

use super::*;
use crate::{
    external::{ExternalMsg, Line},
    store::{ExternalRecord, Kept},
};

const MAX_RUNS: usize = 100;
const MAX_OF_PROGRAM: usize = 20;
const MAX_CONNECTED: usize = 8;
const MAX_NEW: usize = 10;
const NEW_WINDOW_MS: u64 = 60 * 1000;
const KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const RETURN_AFTER: Duration = Duration::from_millis(500);
const MAX_RUN_BYTES: u64 = 4 * 1024 * 1024;
const SMALL_BYTES: u64 = 1024;
const MAX_OUTLINE_BYTES: usize = 128 * 1024;

pub struct Externals {
    all: BTreeMap<u32, External>,
    next: u32,
    changed: HashSet<u32>,
    removed: Vec<u32>,
}

struct External {
    record: ExternalRecord,
    line: Option<Open>,
    entered: Option<Instant>,
    outline: usize,
    unsaved: bool,
    written: HashSet<(Id, u32)>,
}

struct Open {
    line: Line,
    told: u64,
    saved: u64,
    decided: HashSet<(Id, Id)>,
}

impl Externals {
    pub fn new(records: Vec<ExternalRecord>, next: u32) -> Self {
        let all = records.into_iter().filter_map(|record| {
            let RunId::External(id) = record.run.id() else { return None };
            Some((id, External::new(record, None)))
        });
        Self { all: all.collect(), next, changed: HashSet::new(), removed: vec![] }
    }

    pub fn list(&self) -> Vec<Outline> {
        let mut all: Vec<_> = self.all.values().map(|external| &external.record).collect();
        all.sort_by_key(|record| (record.run.closed_at().is_some(), Reverse(record.touched_at)));
        all.into_iter().map(|record| record.run.outline().into()).collect()
    }

    fn at(&mut self, from: &Outbox) -> Option<(u32, &mut External)> {
        let here = |e: &External| e.line.as_ref().is_some_and(|o| o.line.outbox.same(from));
        self.all.iter_mut().find(|(_, external)| here(external)).map(|(id, e)| (*id, e))
    }

    fn of<'a>(&'a self, program: &'a str) -> impl Iterator<Item = (&'a u32, &'a External)> {
        self.all.iter().filter(move |(_, e)| e.record.run.program() == Some(program))
    }

    fn oldest_closed(&self, program: &str) -> Option<u32> {
        let closed = self.of(program).filter(|(_, e)| e.is_history());
        closed.min_by_key(|(_, e)| e.record.touched_at).map(|(id, _)| *id)
    }

    fn remove(&mut self, id: u32) -> Option<External> {
        let gone = self.all.remove(&id)?;
        self.changed.remove(&id);
        self.removed.push(id);
        Some(gone)
    }

    fn expire(&mut self, now: u64) -> Vec<u32> {
        let old =
            |e: &External| e.line.is_none() && now.saturating_sub(e.record.touched_at) > KEEP_MS;
        let old: Vec<_> = self.all.iter().filter(|(_, e)| old(e)).map(|(id, _)| *id).collect();
        old.iter().for_each(|id| drop(self.remove(*id)));
        old
    }

    fn make_room(&mut self, program: &str, now: u64) -> Result<Vec<u32>, Denied> {
        let fresh = |e: &External| now.saturating_sub(e.record.run.created_at()) < NEW_WINDOW_MS;
        if self.of(program).filter(|(_, e)| fresh(e)).count() >= MAX_NEW {
            return Err(Denied::TooFast);
        }
        if self.connected(program) >= MAX_CONNECTED {
            return Err(Denied::TooMany { max: MAX_CONNECTED as u32 });
        }
        let mut gone = vec![];
        if self.of(program).count() >= MAX_OF_PROGRAM {
            let too_many = Denied::TooMany { max: MAX_OF_PROGRAM as u32 };
            gone.push(self.oldest_closed(program).ok_or(too_many)?);
        } else if self.all.len() >= MAX_RUNS {
            let programs = self.all.values().filter(|e| e.is_history());
            let programs = programs.filter_map(|e| e.record.run.program());
            let most = programs.max_by_key(|program| self.of(program).count());
            let oldest = most.and_then(|program| self.oldest_closed(program));
            gone.push(oldest.ok_or(Denied::TooMany { max: MAX_RUNS as u32 })?);
        }
        gone.iter().for_each(|id| drop(self.remove(*id)));
        Ok(gone)
    }

    fn connected(&self, program: &str) -> usize {
        self.of(program).filter(|(_, e)| e.line.is_some()).count()
    }
}

impl External {
    fn new(record: ExternalRecord, line: Option<Line>) -> Self {
        let outline = json_len(&record.run);
        let open = |line| Open { line, told: 0, saved: 0, decided: HashSet::new() };
        let entered = line.is_some().then(Instant::now);
        let (line, unsaved) = (line.map(open), false);
        Self { record, line, entered, outline, unsaved, written: HashSet::new() }
    }

    fn is_history(&self) -> bool {
        self.line.is_none() && self.record.run.closed_at().is_some()
    }

    fn fits(&self, report: &Report, bytes: usize) -> Result<(), Rejected> {
        let left = MAX_RUN_BYTES.saturating_sub(self.record.written);
        let writes = matches!(report, Report::Write { .. });
        if bytes as u64 > left && (writes || bytes as u64 > SMALL_BYTES) {
            return Err(Rejected::TooLong { max: MAX_RUN_BYTES as u32 });
        }
        let grows = match report {
            Report::Write { .. } | Report::Settled { .. } | Report::Closed { .. } => false,
            Report::Ended { error, .. } => error.is_some(),
            _ => true,
        };
        if grows && self.outline + bytes > MAX_OUTLINE_BYTES {
            return Err(Rejected::TooLong { max: MAX_OUTLINE_BYTES as u32 });
        }
        Ok(())
    }

    fn unsaved(&self) -> bool {
        self.unsaved || self.line.as_ref().is_some_and(|open| open.saved < open.told)
    }

    fn kept(&self) -> Kept<'_> {
        let transcript = |(step, attempt): &(Id, u32)| {
            let found = self.record.run.step(step)?;
            let found = found.attempts.iter().find(|a| a.number == *attempt)?;
            Some((step.clone(), *attempt, found.transcript()?))
        };
        Kept { record: &self.record, talks: self.written.iter().filter_map(transcript).collect() }
    }

    fn saved(&mut self) {
        self.unsaved = false;
        self.written.clear();
        match &mut self.line {
            Some(open) => {
                if open.saved < open.told {
                    open.saved = open.told;
                    open.line.outbox.send(&Told::Saved { line: open.told });
                }
            }
            None => return self.record.run = self.record.run.outline(),
        }
        let run = &mut self.record.run;
        let over = run.steps().iter().flat_map(|step| {
            let over = |a: &&run::Attempt| a.ended.is_some() && a.transcript().is_some();
            step.attempts.iter().filter(over).map(|a| (step.info.id.clone(), a.number))
        });
        for (step, attempt) in over.collect::<Vec<_>>() {
            let _ = run.unload(&step, attempt);
        }
    }
}

impl<B: Backend> Engine<B> {
    pub(super) fn external_msg(&mut self, msg: ExternalMsg) {
        match msg {
            ExternalMsg::Enter { entrance, line, entered } => {
                let outbox = line.outbox.clone();
                let result = self.enter(entrance, line);
                let ok = result.is_ok();
                outbox.send(&result.unwrap_or_else(|reason| Told::Refused { reason }));
                let _ = entered.send(ok);
            }
            ExternalMsg::Report { from, line, bytes, report } => {
                self.external_report(&from, line, bytes, report);
            }
            ExternalMsg::Gone { from, done } => self.external_gone(&from, done),
        }
    }

    fn enter(&mut self, entrance: Entrance, line: Line) -> Result<Told, Denied> {
        if self.stopping {
            return Err(Denied::Closing);
        }
        self.expire_externals();
        match entrance {
            Entrance::Open { program, title, can, .. } => {
                self.open_external(program.trim().into(), title, can, line)
            }
            Entrance::Resume { run, key, can, .. } => self.resume_external(run, &key, can, line),
        }
    }

    fn open_external(
        &mut self,
        program: String,
        title: String,
        can: Abilities,
        line: Line,
    ) -> Result<Told, Denied> {
        let (now, id) = (now_ms(), self.externals.next);
        let run = Run::new(RunId::External(id), Some(program.clone()), title, can, now);
        let run = run.map_err(|_| Denied::BadText)?;
        let key = new_key().ok_or(Denied::NotSaved)?;
        let gone = self.externals.make_room(&program, now)?;
        self.forget_externals(gone);
        let record = ExternalRecord { run, key: digest(&key), touched_at: now, written: 0 };
        let mut external = External::new(record, Some(line));
        external.unsaved = true;
        self.externals.next += 1;
        self.externals.all.insert(id, external);
        if !self.save_externals() {
            self.externals.all.remove(&id);
            return Err(Denied::NotSaved);
        }
        self.external_changed(id);
        Ok(Told::Opened { run: id, key })
    }

    fn resume_external(
        &mut self,
        id: u32,
        key: &str,
        can: Option<Abilities>,
        line: Line,
    ) -> Result<Told, Denied> {
        let external = self.externals.all.get(&id);
        let known_key = external.map_or([0; 32], |external| external.record.key);
        let same = bool::from(digest(key).ct_eq(&known_key));
        let external = external.filter(|_| same).ok_or(Denied::BadKey)?;
        if external.line.is_some() {
            return Err(Denied::Busy);
        }
        if external.record.run.closed_at().is_some() {
            return Err(Denied::Closed);
        }
        if external.entered.is_some_and(|at| at.elapsed() < RETURN_AFTER) {
            return Err(Denied::TooFast);
        }
        let program = external.record.run.program().unwrap_or_default();
        if self.externals.connected(program) >= MAX_CONNECTED {
            return Err(Denied::TooMany { max: MAX_CONNECTED as u32 });
        }
        let mut record = external.record.clone();
        let now = record.run.steps().iter().filter_map(|step| {
            let now = step.current().filter(|now| now.transcript().is_none())?;
            Some((step.info.id.clone(), now.number))
        });
        let mut over = vec![];
        for (step, attempt) in now.collect::<Vec<_>>() {
            let talk = self.external_talk(id, &step, attempt).map_err(|_| Denied::NotSaved)?;
            let _ = record.run.load(&step, attempt, talk);
            over.push((step, attempt));
        }
        let can = can.unwrap_or(record.run.can());
        let _ = record.run.apply(Report::Connected { can });
        let steps = known(&record.run);
        for (step, attempt) in over {
            let _ = record.run.unload(&step, attempt);
        }
        let mut external = External::new(record, Some(line));
        external.unsaved = true;
        if let Some(old) = self.externals.all.remove(&id) {
            external.written = old.written;
        }
        self.externals.all.insert(id, external);
        self.external_changed(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        Ok(Told::Resumed { run: id, steps })
    }

    fn external_report(
        &mut self,
        from: &Outbox,
        line: u64,
        bytes: usize,
        report: Result<Report, Rejected>,
    ) {
        let Some((id, _)) = self.externals.at(from) else { return };
        let applied = report.and_then(|report| self.apply_external(id, bytes, report));
        let Some(external) = self.externals.all.get_mut(&id) else { return };
        if let Some(open) = &mut external.line {
            open.told = line;
        }
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        let applied = match applied {
            Ok(applied) => applied,
            Err(reason) => {
                from.send(&Told::Rejected { line, reason });
                return;
            }
        };
        if !applied.changed() {
            return;
        }
        external.unsaved = true;
        external.record.touched_at = now_ms();
        external.record.written += bytes as u64;
        if applied.outline {
            external.outline = json_len(&external.record.run);
            self.external_changed(id);
        }
        for run::Written { step, attempt, write } in applied.writes {
            let external = self.externals.all.get_mut(&id).expect("sigue ahí");
            external.written.insert((step.clone(), attempt));
            self.send_writes(RunId::External(id), &step, attempt, vec![write]);
        }
    }

    fn apply_external(
        &mut self,
        id: u32,
        bytes: usize,
        report: Report,
    ) -> Result<run::Applied, Rejected> {
        let external = &self.externals.all[&id];
        external.fits(&report, bytes)?;
        let unread = match &report {
            Report::Write { step, attempt, .. } => {
                let now = external.record.run.step(step).and_then(|step| step.current());
                now.filter(|now| now.number == *attempt && now.transcript().is_none())
                    .map(|now| (step.clone(), now.number))
            }
            _ => None,
        };
        if let Some((step, attempt)) = unread {
            let talk = self.external_talk(id, &step, attempt).map_err(|_| Rejected::NotLoaded)?;
            let external = self.externals.all.get_mut(&id).expect("sigue ahí");
            external.record.run.load(&step, attempt, talk)?;
        }
        self.externals.all.get_mut(&id).expect("sigue ahí").record.run.apply(report)
    }

    fn external_gone(&mut self, from: &Outbox, done: oneshot::Sender<()>) {
        if let Some((id, external)) = self.externals.at(from) {
            let _ = external.record.run.apply(Report::Disconnected);
            external.unsaved = true;
            self.save();
            let external = self.externals.all.get_mut(&id).expect("sigue ahí");
            external.line = None;
            if !external.unsaved {
                external.saved();
            }
            self.external_changed(id);
        }
        let _ = done.send(());
    }

    pub(super) fn order_external(&mut self, id: u32, order: Order) -> Result<()> {
        let run = RunId::External(id);
        let external = self.externals.all.get_mut(&id).because(Problem::UnknownRun { run })?;
        match &order {
            Order::Say { files, .. } if !files.is_empty() => bail!(Problem::CannotDo { run }),
            Order::Say { text, .. } => {
                if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES {
                    bail!(Problem::MessageLength { max: MAX_PROMPT_BYTES as u32 });
                }
            }
            Order::Answer { text, .. } => check_text(text)?,
            Order::Reject { reason, .. } if reason.len() > MAX_TEXT_BYTES => check_text(reason)?,
            _ => {}
        }
        external.record.run.accepts(&order).map_err(Problem::Refused)?;
        let open = external.line.as_mut().because(Problem::Refused(Refused::Disconnected))?;
        let decided = match &order {
            Order::Answer { step, need, .. }
            | Order::Approve { step, need, .. }
            | Order::Reject { step, need, .. } => Some((step.clone(), need.clone())),
            _ => None,
        };
        if decided.as_ref().is_some_and(|decided| open.decided.contains(decided)) {
            bail!(Problem::Refused(Refused::NotWaiting));
        }
        if !open.line.outbox.send(&Told::Order { order }) {
            bail!(Problem::Refused(Refused::Disconnected));
        }
        open.decided.extend(decided);
        Ok(())
    }

    pub(super) fn delete_external(&mut self, id: u32) -> Result<()> {
        let run = RunId::External(id);
        let gone = self.externals.remove(id).because(Problem::UnknownRun { run })?;
        if let Some(open) = gone.line {
            open.line.outbox.send(&Told::Deleted);
            open.line.over.cancel();
        }
        self.forget_externals(vec![id]);
        Ok(())
    }

    pub(super) fn external_step(&mut self, id: u32, step: &Id) -> Result<Reply> {
        let run = RunId::External(id);
        let external = self.externals.all.get(&id).because(Problem::UnknownRun { run })?;
        let unknown = Problem::UnknownStep { step: step.to_string() };
        let now = external.record.run.step(step).because(unknown)?.current();
        let attempt = now.map_or(1, |now| now.number);
        let transcript = match now.map(|now| now.transcript()) {
            None => Transcript::default(),
            Some(Some(talk)) => talk.clone(),
            Some(None) => self.external_talk(id, step, attempt)?,
        };
        Ok(Reply::Transcript { attempt, transcript, offered: true })
    }

    fn external_talk(&self, id: u32, step: &Id, attempt: u32) -> Result<Transcript> {
        let talk = self.store.external_talk(id, step, attempt);
        talk.inspect_err(|e| eprintln!("stardustd: {}: {}", RunId::External(id), explain(e)))
    }

    pub(super) fn expire_externals(&mut self) {
        let gone = self.externals.expire(now_ms());
        self.forget_externals(gone);
    }

    fn forget_externals(&mut self, gone: Vec<u32>) {
        for id in gone {
            let run = RunId::External(id);
            self.watchers.retain(|watcher| watcher.run() != run);
            self.broadcast(|| ServerMessage::RunRemoved { run });
            self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        }
    }

    fn external_changed(&mut self, id: u32) {
        self.externals.changed.insert(id);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    pub(super) fn tell_externals(&mut self) {
        let mut changed: Vec<_> = self.externals.changed.drain().collect();
        changed.sort_unstable();
        for id in changed {
            let Some(external) = self.externals.all.get(&id) else { continue };
            let outline = external.record.run.outline();
            self.broadcast(|| ServerMessage::Run(outline.into()));
        }
    }

    pub(super) fn save_externals(&mut self) -> bool {
        let all = &mut self.externals;
        let unsaved = all.all.values().filter(|external| external.unsaved);
        let kept: Vec<_> = unsaved.map(External::kept).collect();
        if !(kept.is_empty() && all.removed.is_empty())
            && let Err(e) = self.store.save_externals(kept, &all.removed)
        {
            eprintln!("stardustd: {}", t!(daemon.unsaved_externals, error = explain(&e)));
            self.save_at = Some(Instant::now() + TICK);
            return false;
        }
        all.removed.clear();
        all.all.values_mut().filter(|external| external.unsaved()).for_each(External::saved);
        true
    }
}

fn new_key() -> Option<String> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).ok()?;
    Some(key.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}
