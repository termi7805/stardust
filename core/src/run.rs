use std::{
    collections::{HashMap, HashSet},
    fmt,
};

use serde::{Deserialize, Serialize};

use crate::{Failure, JobId, PermissionMode, Problem, ProjectId, SessionId, is_deceptive};

mod pen;
#[cfg(test)]
mod pen_tests;
mod plan;
mod report;
mod step;
#[cfg(test)]
mod tests;
mod transcript;

pub use plan::{Outline, Phase, Plan};
pub use report::{Abilities, Applied, Order, Refused, Rejected, Report, Written};
pub use step::{
    Ask, Attempt, Changes, End, Id, Link, Need, Outcome, Parent, Status, Step, StepInfo, StepKind,
};
pub use transcript::{
    Change, Content, Entry, MAX_ENTRY_BYTES, MAX_RESULT_BYTES, MAX_TRANSCRIPT_BYTES, Transcript,
    Turn, TurnEnd, Write,
};

const MAX_STEPS: usize = 500;
const MAX_DEPTH: usize = 8;
const MAX_LINKS: usize = 1000;
const MAX_ATTEMPTS: usize = 1000;
const MAX_NEEDS: usize = 20;
const MAX_QUESTIONS: usize = 10;
const MAX_NAME_CHARS: usize = 200;
const MAX_PERMISSION_DETAIL_BYTES: usize = 4 * 1024;
pub const UNNAMED: &str = "…";
const MAX_TEXTS_BYTES: usize = 256 * 1024;

type Result<T = (), E = Rejected> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunId {
    Session(SessionId),
    Workflow(JobId),
    External(u32),
}

impl From<SessionId> for RunId {
    fn from(id: SessionId) -> Self {
        Self::Session(id)
    }
}

impl From<JobId> for RunId {
    fn from(id: JobId) -> Self {
        Self::Workflow(id)
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(id) => id.fmt(f),
            Self::Workflow(id) => id.fmt(f),
            Self::External(id) => write!(f, "X-{id:02}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    id: RunId,
    program: Option<String>,
    title: String,
    project: Option<ProjectId>,
    archived: bool,
    #[serde(default)]
    mode: PermissionMode,
    #[serde(default)]
    own_mode: bool,
    can: Abilities,
    connected: bool,
    created_at: u64,
    closed_at: Option<u64>,
    steps: Vec<Step>,
    links: Vec<Link>,
}

impl Run {
    pub fn new(
        id: RunId,
        program: Option<String>,
        title: String,
        can: Abilities,
        now: u64,
    ) -> Result<Self> {
        check_name(&title)?;
        program.as_deref().map_or(Ok(()), check_name)?;
        if matches!(id, RunId::External(_)) != program.is_some() {
            return Err(Rejected::NotAllowed);
        }
        Ok(Self {
            id,
            program,
            title,
            project: None,
            archived: false,
            mode: PermissionMode::Sandbox,
            own_mode: false,
            can,
            connected: true,
            created_at: now,
            closed_at: None,
            steps: vec![],
            links: vec![],
        })
    }

    pub fn id(&self) -> RunId {
        self.id
    }

    pub fn program(&self) -> Option<&str> {
        self.program.as_deref()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn project(&self) -> Option<ProjectId> {
        self.project
    }

    pub fn archived(&self) -> bool {
        self.archived
    }

    pub fn mode(&self) -> PermissionMode {
        self.mode
    }

    pub fn own_mode(&self) -> bool {
        self.own_mode
    }

    pub fn can(&self) -> Abilities {
        self.can
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn created_at(&self) -> u64 {
        self.created_at
    }

    pub fn closed_at(&self) -> Option<u64> {
        self.closed_at
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn step(&self, id: &Id) -> Option<&Step> {
        self.steps.iter().find(|s| s.info.id == *id)
    }

    pub fn needs(&self) -> impl Iterator<Item = (&Step, &Need)> {
        let open = |step: &Step| step.current().is_some_and(|a| a.status() == Status::Waiting);
        self.steps.iter().filter(move |s| open(s)).flat_map(|step| {
            let needs = step.current().into_iter().flat_map(|a| &a.needs);
            needs.filter(|n| !n.settled).map(move |need| (step, need))
        })
    }

    pub fn status(&self) -> Status {
        use Outcome::*;
        if self.needs().next().is_some() {
            return Status::Waiting;
        }
        if self.steps.is_empty() && self.closed_at.is_some() {
            return Status::Ended(Stopped);
        }
        let top = self.steps.iter().filter(|s| s.info.parent.is_none());
        let all: Vec<_> = top.map(Step::status).collect();
        for outcome in [Limit, Failed] {
            if all.contains(&Status::Ended(outcome)) {
                return Status::Ended(outcome);
            }
        }
        if all.iter().all(|s| *s == Status::Pending) {
            return Status::Pending;
        }
        if all.iter().any(|s| matches!(s, Status::Pending | Status::Working)) {
            return Status::Working;
        }
        let ended = [Stopped, Done].map(Status::Ended);
        ended.into_iter().find(|s| all.contains(s)).unwrap_or(Status::Ended(Skipped))
    }

    fn spenders(&self) -> impl Iterator<Item = &Step> {
        let whole = matches!(self.id, RunId::Workflow(_));
        let spends = |step: &Step| step.tokens().is_some() || step.cost_usd().is_some();
        let told: Vec<&Id> =
            self.steps.iter().filter(|step| spends(step)).map(|step| &step.info.id).collect();
        let counted = move |step: &Step| {
            step.info.parent.as_ref().is_some_and(|parent| told.contains(&&parent.step))
        };
        self.steps.iter().filter(move |step| !whole || !counted(step))
    }

    pub fn tokens(&self) -> Option<u64> {
        self.spenders().filter_map(Step::tokens).reduce(u64::saturating_add)
    }

    pub fn cost_usd(&self) -> Option<f64> {
        self.spenders().filter_map(Step::cost_usd).reduce(|a, b| a + b)
    }

    pub fn outline(&self) -> Self {
        let steps = self.steps.iter().map(|step| Step {
            info: step.info.clone(),
            attempts: step.attempts.iter().map(Attempt::outline).collect(),
        });
        let links = self.links.clone();
        let (program, title) = (self.program.clone(), self.title.clone());
        Self { program, title, steps: steps.collect(), links, ..*self }
    }

    pub fn load(&mut self, step: &Id, attempt: u32, transcript: Transcript) -> Result {
        let found = self.attempt_mut(step, attempt)?;
        found.transcript.get_or_insert(transcript);
        Ok(())
    }

    pub fn unload(&mut self, step: &Id, attempt: u32) -> Result {
        let found = self.attempt_mut(step, attempt)?;
        if found.ended.is_none() {
            return Err(Rejected::StillOpen);
        }
        found.transcript = None;
        Ok(())
    }

    pub fn forget(&mut self, step: &Id) {
        let mut gone = vec![step.clone()];
        for step in &self.steps {
            if step.info.parent.as_ref().is_some_and(|above| gone.contains(&above.step)) {
                gone.push(step.info.id.clone());
            }
        }
        self.steps.retain(|step| !gone.contains(&step.info.id));
        self.links.retain(|link| !gone.contains(&link.from) && !gone.contains(&link.to));
    }

    pub fn accepts(&self, order: &Order) -> Result<(), Refused> {
        let can = self.can;
        let (able, step) = match order {
            Order::Say { step, .. } => (can.say, Some(step)),
            Order::Interrupt { step } => (can.interrupt, Some(step)),
            Order::Answer { step, .. } => (can.answer, Some(step)),
            Order::Approve { step, .. } | Order::Reject { step, .. } => (can.approve, Some(step)),
            Order::Decide { step, .. } => (can.decide, Some(step)),
            Order::Retry { step } => (can.retry, Some(step)),
            Order::Cancel => (can.cancel, None),
        };
        if !able {
            return Err(Refused::Unsupported);
        }
        if !self.connected {
            return Err(Refused::Disconnected);
        }
        if self.closed_at.is_some() {
            return Err(Refused::Closed);
        }
        let Some(id) = step else { return Ok(()) };
        let step = self.step(id).ok_or_else(|| Refused::UnknownStep(id.clone()))?;
        let status = step.status();
        let asked = |need: &Id| {
            let open = self.needs().find(|(s, n)| s.info.id == *id && n.id == *need);
            open.map(|(_, need)| &need.ask).ok_or(Refused::NotWaiting)
        };
        match order {
            Order::Say { .. } if step.info.kind != StepKind::Agent => Err(Refused::Unsupported),
            Order::Say { .. } if step.info.parent.is_some() && step.is_over() => {
                Err(Refused::NotWorking)
            }
            Order::Say { .. } | Order::Cancel => Ok(()),
            Order::Interrupt { .. } => match status {
                Status::Working | Status::Waiting => Ok(()),
                _ => Err(Refused::NotWorking),
            },
            Order::Retry { .. } if step.is_over() => Ok(()),
            Order::Retry { .. } => Err(Refused::StillWorking),
            Order::Answer { need, .. } => match asked(need)? {
                Ask::Questions { .. } => Ok(()),
                Ask::Approve { .. } | Ask::Permission { .. } => Err(Refused::NotWaiting),
            },
            Order::Approve { need, commit, .. } => match asked(need)? {
                Ask::Approve { commit: shown } if shown == commit => Ok(()),
                Ask::Approve { .. } => Err(Refused::CommitChanged),
                Ask::Questions { .. } | Ask::Permission { .. } => Err(Refused::NotWaiting),
            },
            Order::Reject { need, .. } => match asked(need)? {
                Ask::Approve { .. } => Ok(()),
                Ask::Questions { .. } | Ask::Permission { .. } => Err(Refused::NotWaiting),
            },
            Order::Decide { need, .. } => match asked(need)? {
                Ask::Permission { .. } => Ok(()),
                Ask::Questions { .. } | Ask::Approve { .. } => Err(Refused::NotWaiting),
            },
        }
    }

    pub fn apply(&mut self, report: Report) -> Result<Applied> {
        match report {
            Report::Title { title } => {
                check_name(&title)?;
                Ok(set(&mut self.title, title))
            }
            Report::Project { project } => Ok(set(&mut self.project, project)),
            Report::Archived { archived } => Ok(set(&mut self.archived, archived)),
            Report::Mode { mode, own } => {
                if self.is_external() {
                    return Err(Rejected::NotAllowed);
                }
                let outline = (self.mode, self.own_mode) != (mode, own);
                (self.mode, self.own_mode) = (mode, own);
                Ok(Applied { outline, ..Applied::NOTHING })
            }
            Report::Connected { can } => {
                let outline = (self.connected, self.can) != (true, can);
                (self.connected, self.can) = (true, can);
                Ok(Applied { outline, ..Applied::NOTHING })
            }
            Report::Disconnected => Ok(set(&mut self.connected, false)),
            Report::Step { step } => self.declare(step),
            Report::Link { link } => self.link(link),
            Report::Queued { step, attempt } => match self.aim(&step, attempt)? {
                (_, Aim::Current) => Ok(Applied::NOTHING),
                (at, Aim::Next) => {
                    self.add_attempt(at, attempt)?;
                    Ok(Applied::OUTLINE)
                }
            },
            Report::Started { step, attempt, at } => self.start(&step, attempt, at),
            Report::Progress { step, attempt, model, tokens, cost_usd, log_lines } => {
                model.as_deref().map_or(Ok(()), check_name)?;
                amount(cost_usd)?;
                self.edit(&step, attempt, |now| {
                    now.model = model.or(now.model.take());
                    now.tokens = now.tokens.max(tokens);
                    now.cost_usd = match (now.cost_usd, cost_usd) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    now.log_lines = now.log_lines.max(log_lines.unwrap_or_default());
                })
            }
            Report::Changes { step, attempt, changes } => {
                if self.is_external() {
                    return Err(Rejected::NotAllowed);
                }
                check_commit(&changes.commit)?;
                self.edit(&step, attempt, |now| now.changes = Some(changes))
            }
            Report::Need { step, attempt, need } => self.ask(&step, attempt, need),
            Report::Settled { step, attempt, need } => {
                let at = self.current(&step, attempt)?;
                let needs = &mut self.attempt_at(at).needs;
                let known = needs.iter().position(|n| n.id == need);
                let known = known.ok_or(Rejected::UnknownNeed(need))?;
                self.edit(&step, attempt, |now| now.needs[known].settled = true)
            }
            Report::Write { step, attempt, write } => self.write(step, attempt, write),
            Report::Ended { step, attempt, at, outcome, error, result } => {
                self.end(&step, attempt, End { at, outcome, error }, result)
            }
            Report::Closed { at } => self.close(at),
        }
    }

    fn is_external(&self) -> bool {
        matches!(self.id, RunId::External(_))
    }

    fn open(&self) -> Result {
        if self.closed_at.is_some() { Err(Rejected::Closed) } else { Ok(()) }
    }

    fn index(&self, id: &Id) -> Result<usize> {
        let found = self.steps.iter().position(|s| s.info.id == *id);
        found.ok_or_else(|| Rejected::UnknownStep(id.clone()))
    }

    fn attempt_mut(&mut self, step: &Id, attempt: u32) -> Result<&mut Attempt> {
        let at = self.index(step)?;
        let found = self.steps[at].attempts.iter_mut().find(|a| a.number == attempt);
        found.ok_or(Rejected::NotStarted)
    }

    fn attempt_at(&mut self, step: usize) -> &mut Attempt {
        self.steps[step].attempts.last_mut().expect("el paso ya tiene un intento")
    }

    fn aim(&self, id: &Id, attempt: u32) -> Result<(usize, Aim)> {
        let at = self.index(id)?;
        let step = &self.steps[at];
        let last = step.current().map_or(0, |a| a.number);
        let next = last.saturating_add(1);
        match attempt {
            0 => Err(Rejected::Gap { expected: step.number().into() }),
            _ if attempt < last => Err(Rejected::OldAttempt),
            _ if attempt == last => Ok((at, Aim::Current)),
            _ if attempt > next => Err(Rejected::Gap { expected: next.into() }),
            _ if last > 0 && !step.is_over() => Err(Rejected::StillOpen),
            _ => Ok((at, Aim::Next)),
        }
    }

    fn current(&self, id: &Id, attempt: u32) -> Result<usize> {
        match self.aim(id, attempt)? {
            (at, Aim::Current) => Ok(at),
            (_, Aim::Next) => Err(Rejected::NotStarted),
        }
    }

    fn check_parent(&self, parent: Option<&Parent>, started: bool) -> Result {
        let Some(Parent { step, attempt }) = parent else { return Ok(()) };
        let above = &self.steps[self.index(step)?];
        let now = above.number();
        if *attempt == 0 || *attempt > now {
            return Err(Rejected::Gap { expected: now.into() });
        }
        if *attempt < now {
            return Err(Rejected::OldAttempt);
        }
        if above.is_over() {
            return Err(Rejected::Ended);
        }
        if started && above.current().is_none_or(|a| a.started_at.is_none()) {
            return Err(Rejected::NotStarted);
        }
        Ok(())
    }

    fn ancestors<'a>(&'a self, id: &'a Id) -> impl Iterator<Item = &'a Id> {
        let above = |id: &&'a Id| Some(&self.step(id)?.info.parent.as_ref()?.step);
        std::iter::successors(above(&id), above).take(MAX_DEPTH)
    }

    fn declare(&mut self, new: StepInfo) -> Result<Applied> {
        check_name(&new.name)?;
        if self.is_external() && (new.engine.is_some() || new.worktree.is_some()) {
            return Err(Rejected::NotAllowed);
        }
        if new.engine.as_ref().is_some_and(|engine| !engine.valid()) {
            return Err(Rejected::BadText);
        }
        if let Ok(at) = self.index(&new.id) {
            let old = &self.steps[at].info;
            if *old == new {
                return Ok(Applied::NOTHING);
            }
            self.open()?;
            if (&old.parent, old.kind) != (&new.parent, new.kind) {
                return Err(Rejected::Conflict);
            }
            let step = &mut self.steps[at];
            if step.info.engine != new.engine
                && let Some(now) = step.attempts.last_mut().filter(|a| a.ended.is_none())
            {
                now.model = None;
            }
            step.info = new;
            return Ok(Applied::OUTLINE);
        }
        self.open()?;
        self.check_parent(new.parent.as_ref(), false)?;
        let depth = |p: &Parent| 1 + self.ancestors(&p.step).count();
        if new.parent.as_ref().map_or(0, depth) >= MAX_DEPTH {
            return Err(Rejected::TooMany { max: MAX_DEPTH as u32 });
        }
        room(self.steps.len(), MAX_STEPS)?;
        self.steps.push(Step { info: new, attempts: vec![] });
        Ok(Applied::OUTLINE)
    }

    fn link(&mut self, link: Link) -> Result<Applied> {
        self.index(&link.from)?;
        self.index(&link.to)?;
        if !link.label.is_empty() {
            check_name(&link.label)?;
        }
        if let Some(old) = self.links.iter().find(|l| (&l.from, &l.to) == (&link.from, &link.to)) {
            return if *old == link { Ok(Applied::NOTHING) } else { Err(Rejected::Conflict) };
        }
        self.open()?;
        let inside = |a: &Id, b: &Id| self.ancestors(a).any(|id| id == b);
        if self.leads(&link.to, &link.from)
            || inside(&link.from, &link.to)
            || inside(&link.to, &link.from)
        {
            return Err(Rejected::Cycle);
        }
        room(self.links.len(), MAX_LINKS)?;
        self.links.push(link);
        Ok(Applied::OUTLINE)
    }

    fn leads(&self, from: &Id, to: &Id) -> bool {
        let mut after: HashMap<&Id, Vec<&Id>> = HashMap::new();
        for link in &self.links {
            after.entry(&link.from).or_default().push(&link.to);
        }
        let (mut seen, mut left) = (HashSet::from([from]), vec![from]);
        while let Some(id) = left.pop() {
            if id == to {
                return true;
            }
            left.extend(after.get(id).into_iter().flatten().filter(|next| seen.insert(next)));
        }
        false
    }

    fn add_attempt(&mut self, at: usize, number: u32) -> Result {
        self.open()?;
        self.check_parent(self.steps[at].info.parent.as_ref(), false)?;
        room(self.steps.iter().map(|s| s.attempts.len()).sum(), MAX_ATTEMPTS)?;
        self.steps[at].attempts.push(Attempt::new(number));
        Ok(())
    }

    fn start(&mut self, step: &Id, attempt: u32, now: u64) -> Result<Applied> {
        let (at, aim) = self.aim(step, attempt)?;
        if aim == Aim::Current {
            let current = self.attempt_at(at);
            if current.started_at.is_some() {
                return Ok(Applied::NOTHING);
            }
            if current.ended.is_some() {
                return Err(Rejected::Ended);
            }
        }
        self.open()?;
        self.check_parent(self.steps[at].info.parent.as_ref(), true)?;
        if aim == Aim::Next {
            self.add_attempt(at, attempt)?;
        }
        self.attempt_at(at).started_at = Some(now);
        Ok(Applied::OUTLINE)
    }

    fn edit(
        &mut self,
        step: &Id,
        attempt: u32,
        change: impl FnOnce(&mut Attempt),
    ) -> Result<Applied> {
        let at = self.current(step, attempt)?;
        let closed = self.open();
        let now = self.attempt_at(at);
        let mut new = Attempt { transcript: None, ..now.outline() };
        change(&mut new);
        if new == now.outline() {
            return Ok(Applied::NOTHING);
        }
        closed?;
        now.editable()?;
        new.transcript = now.transcript.take();
        *now = new;
        Ok(Applied::OUTLINE)
    }

    fn ask(&mut self, step: &Id, attempt: u32, need: Need) -> Result<Applied> {
        let need = Need { settled: false, ..need };
        match &need.ask {
            Ask::Questions { questions } => {
                if questions.is_empty() || questions.iter().any(|q| q.trim().is_empty()) {
                    return Err(Rejected::BadText);
                }
                room(questions.len() - 1, MAX_QUESTIONS)?;
            }
            Ask::Approve { commit: Some(commit) } => {
                if self.is_external() {
                    return Err(Rejected::NotAllowed);
                }
                check_commit(commit)?;
            }
            Ask::Approve { commit: None } => {}
            Ask::Permission { tool, detail, .. } => {
                if self.is_external() {
                    return Err(Rejected::NotAllowed);
                }
                check_name(tool)?;
                if detail.len() > MAX_PERMISSION_DETAIL_BYTES {
                    return Err(Rejected::TooLong { max: MAX_PERMISSION_DETAIL_BYTES as u32 });
                }
                if detail.chars().any(|c| c != '\n' && c != '\t' && is_deceptive(c)) {
                    return Err(Rejected::BadText);
                }
            }
        }
        let at = self.current(step, attempt)?;
        for past in &self.steps[at].attempts {
            if let Some(old) = past.needs.iter().find(|n| n.id == need.id) {
                let same = past.number == attempt && old.ask == need.ask;
                return if same { Ok(Applied::NOTHING) } else { Err(Rejected::Conflict) };
            }
        }
        self.has_room_for(need.len())?;
        room(self.attempt_at(at).needs.len(), MAX_NEEDS)?;
        self.edit(step, attempt, |now| now.needs.push(need))
    }

    fn has_room_for(&self, more: usize) -> Result {
        let attempts = self.steps.iter().flat_map(|s| &s.attempts);
        let used: usize = attempts.map(Attempt::texts_len).sum();
        if used + more > MAX_TEXTS_BYTES {
            return Err(Rejected::TooLong { max: MAX_TEXTS_BYTES as u32 });
        }
        Ok(())
    }

    fn write(&mut self, step: Id, attempt: u32, write: Write) -> Result<Applied> {
        let at = self.current(&step, attempt)?;
        let (closed, external) = (self.open(), self.is_external());
        let now = self.attempt_at(at);
        let transcript = now.transcript.as_ref().ok_or(Rejected::NotLoaded)?;
        let entry = match &write {
            Write::Finished { .. } => return Err(Rejected::NotAllowed),
            Write::Entry { change: Change::Add { content }, .. } => {
                if external && !allowed_outside(content) {
                    return Err(Rejected::NotAllowed);
                }
                true
            }
            Write::Entry { .. } => true,
            Write::TurnStarted { .. } | Write::TurnEnded { .. } => false,
        };
        if !transcript.has_news(&write)? {
            return Ok(Applied::NOTHING);
        }
        closed?;
        if now.ended.is_some() {
            return Err(Rejected::Ended);
        }
        if !entry {
            now.editable()?;
        }
        now.perform(write.clone());
        Ok(Applied { outline: !entry, writes: vec![Written { step, attempt, write }] })
    }

    fn end(&mut self, step: &Id, attempt: u32, end: End, result: String) -> Result<Applied> {
        let (at, aim) = self.aim(step, attempt)?;
        let skipped = end.outcome == Outcome::Skipped;
        if aim == Aim::Current && self.attempt_at(at).ended.is_some() {
            return Ok(Applied::NOTHING);
        }
        self.open()?;
        let started = aim == Aim::Current && self.attempt_at(at).started_at.is_some();
        if started == skipped {
            return Err(if started { Rejected::Conflict } else { Rejected::NotStarted });
        }
        if let Some(error) = &end.error {
            if self.is_external() && !plain(error) {
                return Err(Rejected::NotAllowed);
            }
            self.has_room_for(error.to_string().len())?;
        }
        if result.len() > MAX_RESULT_BYTES {
            return Err(Rejected::TooLong { max: MAX_RESULT_BYTES as u32 });
        }
        let ending = self.open_inside(at);
        self.check_loaded(&ending)?;
        if aim == Aim::Next {
            self.add_attempt(at, attempt)?;
        }
        let mut writes = vec![];
        let now = end.at;
        self.finish(at, end, result, &mut writes);
        for inside in ending.into_iter().filter(|inside| *inside != at) {
            self.leave(inside, now, &mut writes);
        }
        Ok(Applied { outline: true, writes })
    }

    fn close(&mut self, now: u64) -> Result<Applied> {
        if self.closed_at.is_some() {
            return Ok(Applied::NOTHING);
        }
        let ending: Vec<_> =
            (0..self.steps.len()).filter(|at| !self.steps[*at].is_over()).collect();
        self.check_loaded(&ending)?;
        let mut writes = vec![];
        for at in ending {
            self.leave(at, now, &mut writes);
        }
        self.closed_at = Some(now.max(self.created_at));
        Ok(Applied { outline: true, writes })
    }

    fn open_inside(&self, top: usize) -> Vec<usize> {
        let mut found = vec![top];
        for (at, step) in self.steps.iter().enumerate() {
            let inside = step.info.parent.as_ref().is_some_and(|parent| {
                found.iter().any(|above| self.steps[*above].info.id == parent.step)
            });
            if inside && !step.is_over() {
                found.push(at);
            }
        }
        found
    }

    fn check_loaded(&self, steps: &[usize]) -> Result {
        let missing = |at: &usize| {
            let open = self.steps[*at].current().filter(|a| a.ended.is_none());
            open.is_some_and(|a| a.transcript.is_none())
        };
        if steps.iter().any(missing) { Err(Rejected::NotLoaded) } else { Ok(()) }
    }

    fn leave(&mut self, at: usize, now: u64, writes: &mut Vec<Written>) {
        let step = &mut self.steps[at];
        if step.attempts.is_empty() {
            step.attempts.push(Attempt::new(1));
        }
        let outcome = match self.attempt_at(at).status() {
            Status::Pending => Outcome::Skipped,
            Status::Working | Status::Waiting => Outcome::Stopped,
            Status::Ended(outcome) => outcome,
        };
        self.finish(at, End { at: now, outcome, error: None }, String::new(), writes);
    }

    fn finish(&mut self, at: usize, end: End, result: String, writes: &mut Vec<Written>) {
        let step = self.steps[at].info.id.clone();
        let now = self.attempt_at(at);
        let end = End { at: end.at.max(now.started_at.unwrap_or_default()), ..end };
        let write = Write::Finished { at: end.at, outcome: end.outcome, result };
        now.needs.iter_mut().for_each(|n| n.settled = true);
        now.ended = Some(end);
        now.perform(write.clone());
        writes.push(Written { step, attempt: now.number, write });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Aim {
    Current,
    Next,
}

impl Attempt {
    fn outline(&self) -> Self {
        Self {
            number: self.number,
            started_at: self.started_at,
            ended: self.ended.clone(),
            turn: self.turn,
            model: self.model.clone(),
            tokens: self.tokens,
            cost_usd: self.cost_usd,
            log_lines: self.log_lines,
            changes: self.changes.clone(),
            needs: self.needs.clone(),
            transcript: None,
        }
    }

    fn editable(&self) -> Result {
        match (self.started_at, &self.ended) {
            (_, Some(_)) => Err(Rejected::Ended),
            (None, None) => Err(Rejected::NotStarted),
            (Some(_), None) => Ok(()),
        }
    }

    fn perform(&mut self, write: Write) {
        if let Some(transcript) = &mut self.transcript {
            transcript.perform(write);
            self.turn = transcript.turns.back().copied();
        }
    }

    fn texts_len(&self) -> usize {
        let error = self.ended.as_ref().and_then(|end| end.error.as_ref());
        let error = error.map_or(0, |e| e.to_string().len());
        error + self.needs.iter().map(Need::len).sum::<usize>()
    }
}

impl Need {
    fn len(&self) -> usize {
        match &self.ask {
            Ask::Questions { questions } => questions.iter().map(String::len).sum(),
            Ask::Approve { .. } => 0,
            Ask::Permission { tool, detail, .. } => tool.len() + detail.len(),
        }
    }
}

fn set<T: PartialEq>(old: &mut T, new: T) -> Applied {
    let outline = *old != new;
    *old = new;
    Applied { outline, ..Applied::NOTHING }
}

fn room(used: usize, max: usize) -> Result {
    if used < max { Ok(()) } else { Err(Rejected::TooMany { max: max as u32 }) }
}

fn amount(cost_usd: Option<f64>) -> Result {
    let valid = cost_usd.is_none_or(|cost| cost.is_finite() && cost >= 0.);
    if valid { Ok(()) } else { Err(Rejected::BadAmount) }
}

fn check_name(name: &str) -> Result {
    let valid = !name.trim().is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    if valid { Ok(()) } else { Err(Rejected::BadText) }
}

fn check_commit(commit: &str) -> Result {
    let valid = (1..=64).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if valid { Ok(()) } else { Err(Rejected::BadCommit) }
}

fn plain(failure: &Failure) -> bool {
    failure.0.iter().all(|p| matches!(p, Problem::Other { .. }))
}

fn allowed_outside(content: &Content) -> bool {
    match content {
        Content::Person { files, .. } => files.is_empty(),
        Content::Agent { .. } | Content::Tool(_) => true,
        Content::Problem { failure } => plain(failure),
        Content::Note { notice } => matches!(notice, crate::Notice::Text { .. }),
    }
}
