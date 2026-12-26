use std::{collections::BTreeSet, fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Delivery, DeliveryState, DiffStat, JobId, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorktreeId(pub u32);

impl fmt::Display for WorktreeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "W-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStatus {
    Pending,
    Free,
    Busy,
    Saving,
    Delivering,
    Retiring,
    Retired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_branch: String,
    pub base: String,
    pub tip: String,
    pub diff: DiffStat,
    pub status: WorktreeStatus,
    #[serde(default)]
    pub working: BTreeSet<SessionId>,
    #[serde(default)]
    pub job: Option<JobId>,
    pub ready: bool,
    #[serde(default)]
    pub unsaved: bool,
    #[serde(default)]
    pub in_place: bool,
    #[serde(default)]
    pub unprepared: bool,
    #[serde(default)]
    pub deliveries: Vec<Delivery>,
    pub created_at: u64,
}

#[derive(Clone, Debug)]
pub struct Origin {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_branch: String,
    pub base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub branch: String,
    pub base: String,
    pub tip: String,
    pub diff: DiffStat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Ready,
    Create,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeError {
    Creating,
    Busy,
    Saving,
    Delivering,
    Retiring,
    NoFolder,
    NoChanges,
    Changed,
    Unsaved,
    InPlace,
    Gone,
    OfJob(JobId),
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for WorktreeError {}

type Result<T = (), E = WorktreeError> = std::result::Result<T, E>;

impl Worktree {
    pub fn new(id: WorktreeId, origin: Origin, now: u64) -> Self {
        let Origin { repo, path, branch, base_branch, base } = origin;
        Self {
            id,
            repo,
            path,
            branch,
            base_branch,
            tip: base.clone(),
            base,
            diff: DiffStat::default(),
            status: WorktreeStatus::Pending,
            working: BTreeSet::new(),
            job: None,
            ready: false,
            unsaved: false,
            in_place: false,
            unprepared: false,
            deliveries: vec![],
            created_at: now,
        }
    }

    pub fn of_checkout(id: WorktreeId, origin: Origin, now: u64) -> Self {
        let status = WorktreeStatus::Free;
        Self { in_place: true, ready: true, status, ..Self::new(id, origin, now) }
    }

    pub fn looked(&mut self, seen: Option<Snapshot>) {
        if let Some(Snapshot { branch, base, tip, diff }) = seen {
            self.base_branch.clone_from(&branch);
            (self.branch, self.base, self.tip, self.diff) = (branch, base, tip, diff);
        }
        self.rest();
    }

    pub fn commit(&self) -> Option<&str> {
        (self.diff.files > 0).then_some(self.tip.as_str())
    }

    pub fn delivery(&self) -> Option<&Delivery> {
        let commit = self.commit()?;
        let mut sent = self.deliveries.iter().rev().filter(|d| d.commit == commit);
        sent.find(|d| d.state != DeliveryState::Closed)
    }

    pub fn keeps_work(&self) -> bool {
        let merged = self.delivery().is_some_and(|d| d.state == DeliveryState::Merged);
        !self.in_place && (self.unsaved || (self.diff.files > 0 && !merged))
    }

    pub fn at_rest(&self) -> bool {
        use WorktreeStatus::*;
        matches!(self.status, Pending | Free | Retired)
    }

    fn rest(&mut self) {
        self.status = match (self.ready, self.diff.files > 0) {
            (true, _) => WorktreeStatus::Free,
            (false, true) => WorktreeStatus::Retired,
            (false, false) => WorktreeStatus::Pending,
        };
    }

    fn free(&self) -> Result {
        if let Some(job) = self.job {
            return Err(WorktreeError::OfJob(job));
        }
        match self.status {
            WorktreeStatus::Busy => Err(WorktreeError::Busy),
            WorktreeStatus::Saving => Err(WorktreeError::Saving),
            WorktreeStatus::Delivering => Err(WorktreeError::Delivering),
            WorktreeStatus::Retiring => Err(WorktreeError::Retiring),
            _ => Ok(()),
        }
    }

    pub fn can_enter(&self) -> Result {
        if self.in_place && !self.ready {
            return Err(WorktreeError::Gone);
        }
        match self.free() {
            Err(WorktreeError::Busy) if self.ready && !self.unprepared => Ok(()),
            Err(WorktreeError::Busy) => Err(WorktreeError::Creating),
            other => other,
        }
    }

    pub fn enter(&mut self, session: SessionId) -> Result<Entry> {
        self.can_enter()?;
        self.working.insert(session);
        self.status = WorktreeStatus::Busy;
        Ok(if self.ready { Entry::Ready } else { Entry::Create })
    }

    pub fn created(&mut self) {
        self.ready = true;
    }

    pub fn leave(&mut self, session: SessionId) -> bool {
        if !self.working.remove(&session) || !self.working.is_empty() {
            return false;
        }
        if self.ready {
            self.status = WorktreeStatus::Saving;
        } else {
            self.rest();
        }
        self.ready
    }

    pub fn saved(&mut self, result: Option<(String, DiffStat)>) {
        self.unsaved = result.is_none();
        if let Some((tip, diff)) = result {
            (self.tip, self.diff) = (tip, diff);
        }
        self.rest();
    }

    pub fn found(&mut self) {
        self.ready = true;
        self.rest();
    }

    pub fn lost(&mut self) {
        (self.ready, self.unsaved) = (false, false);
        if self.at_rest() {
            self.rest();
        }
    }

    pub fn recover(&mut self) -> bool {
        if self.at_rest() {
            return false;
        }
        let writing = matches!(self.status, WorktreeStatus::Busy | WorktreeStatus::Saving);
        self.unsaved |= writing && self.ready && self.job.is_none() && !self.in_place;
        self.working.clear();
        self.rest();
        true
    }

    pub fn deliver(&mut self, seen: &str) -> Result {
        self.free()?;
        if self.in_place {
            return Err(WorktreeError::InPlace);
        }
        if !self.ready {
            return Err(WorktreeError::NoFolder);
        }
        if self.unsaved {
            return Err(WorktreeError::Unsaved);
        }
        match self.commit() {
            None => return Err(WorktreeError::NoChanges),
            Some(commit) if commit != seen => return Err(WorktreeError::Changed),
            Some(_) => self.status = WorktreeStatus::Delivering,
        }
        Ok(())
    }

    pub fn delivered(&mut self, delivery: Option<Delivery>) {
        self.deliveries.extend(delivery);
        self.rest();
    }

    pub fn restart_from(&mut self, commit: String, ready: bool) {
        (self.base, self.tip) = (commit.clone(), commit);
        (self.diff, self.ready, self.unsaved) = (DiffStat::default(), ready, false);
        if self.at_rest() {
            self.rest();
        }
    }

    pub fn retire(&mut self) -> Result {
        self.free()?;
        if self.in_place {
            return Err(WorktreeError::InPlace);
        }
        self.status = WorktreeStatus::Retiring;
        Ok(())
    }

    pub fn retired(&mut self, gone: bool) {
        if gone {
            (self.ready, self.unsaved) = (false, false);
        }
        self.rest();
    }

    pub fn discarded(&mut self) {
        self.restart_from(self.base.clone(), false);
        self.rest();
    }

    pub fn follow_job(
        &mut self,
        running: bool,
        delivering: bool,
        work: Option<(String, DiffStat)>,
    ) {
        if let Some((tip, diff)) = work {
            (self.tip, self.diff) = (tip, diff);
        }
        if delivering {
            self.status = WorktreeStatus::Delivering;
        } else if running {
            self.status = WorktreeStatus::Busy;
        } else {
            self.rest();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeliveryKind;

    const A: SessionId = SessionId(1);
    const B: SessionId = SessionId(2);

    fn worktree() -> Worktree {
        let origin = Origin {
            repo: "/r".into(),
            path: "/w/1".into(),
            branch: "stardust/wt-1".into(),
            base_branch: "main".into(),
            base: "base".into(),
        };
        Worktree::new(WorktreeId(1), origin, 0)
    }

    fn change(files: u32) -> DiffStat {
        DiffStat { files, added: 1, removed: 0 }
    }

    fn changed() -> Worktree {
        let mut w = worktree();
        w.enter(A).unwrap();
        w.created();
        assert!(w.leave(A));
        w.saved(Some(("c1".into(), change(1))));
        w
    }

    fn delivery(kind: DeliveryKind) -> Delivery {
        Delivery::new(kind, "c1".into(), "hecho".into(), None, 0)
    }

    #[test]
    fn several_agents_share_it_and_the_last_one_saves() {
        let mut w = worktree();
        assert_eq!(w.enter(A), Ok(Entry::Create));
        assert_eq!(w.enter(B), Err(WorktreeError::Creating));
        w.created();
        assert_eq!(w.enter(B), Ok(Entry::Ready));
        assert!(!w.leave(A) && w.status == WorktreeStatus::Busy);
        assert!(!w.leave(A), "ya había salido");
        assert!(w.leave(B) && w.status == WorktreeStatus::Saving);
        assert_eq!(w.enter(A), Err(WorktreeError::Saving));
        w.saved(Some(("c1".into(), change(2))));
        assert_eq!((w.status, w.commit()), (WorktreeStatus::Free, Some("c1")));
        assert_eq!(w.enter(A), Ok(Entry::Ready));
    }

    #[test]
    fn a_folder_that_was_never_created_leaves_it_pending() {
        let mut w = worktree();
        w.enter(A).unwrap();
        assert!(!w.leave(A));
        assert_eq!(w.status, WorktreeStatus::Pending);
    }

    #[test]
    fn only_what_was_seen_is_delivered_and_with_nobody_inside() {
        let mut w = changed();
        assert_eq!(w.deliver("otro"), Err(WorktreeError::Changed));
        w.enter(B).unwrap();
        assert_eq!(w.deliver("c1"), Err(WorktreeError::Busy));
        w.leave(B);
        w.saved(None);
        assert_eq!(w.deliver("c1"), Err(WorktreeError::Unsaved));
        w.enter(B).unwrap();
        w.leave(B);
        w.saved(Some(("c1".into(), change(1))));

        w.deliver("c1").unwrap();
        assert_eq!(w.enter(A), Err(WorktreeError::Delivering));
        assert_eq!(w.retire(), Err(WorktreeError::Delivering));
        w.delivered(None);
        assert_eq!((w.status, w.deliveries.len()), (WorktreeStatus::Free, 0));
        w.deliver("c1").unwrap();
        w.restart_from("m1".into(), true);
        w.delivered(Some(delivery(DeliveryKind::Merge)));
        assert_eq!((w.status, w.commit(), w.base.as_str()), (WorktreeStatus::Free, None, "m1"));
        assert_eq!(w.deliver("m1"), Err(WorktreeError::NoChanges));
    }

    #[test]
    fn retiring_keeps_undelivered_work_and_it_can_be_resumed() {
        let mut w = changed();
        w.enter(A).unwrap();
        assert_eq!(w.retire(), Err(WorktreeError::Busy));
        w.leave(A);
        w.saved(Some(("c1".into(), change(1))));
        assert!(w.keeps_work());
        w.retire().unwrap();
        w.retired(true);
        assert_eq!((w.status, w.commit()), (WorktreeStatus::Retired, Some("c1")));
        assert_eq!(w.deliver("c1"), Err(WorktreeError::NoFolder));
        assert_eq!(w.enter(A), Ok(Entry::Create));
        assert_eq!(w.tip, "c1", "sigue desde su rama");
        w.leave(A);
        assert_eq!(w.status, WorktreeStatus::Retired);
        w.discarded();
        assert_eq!((w.status, w.tip.as_str()), (WorktreeStatus::Pending, "base"));
    }

    #[test]
    fn only_a_merged_delivery_makes_the_branch_expendable() {
        let mut w = changed();
        w.deliveries.push(delivery(DeliveryKind::PullRequest));
        assert!(w.delivery().is_some() && w.keeps_work());
        w.deliveries[0].follow(DeliveryState::Merged);
        assert!(!w.keeps_work());
        w.deliveries[0].state = DeliveryState::Closed;
        assert!(w.delivery().is_none() && w.keeps_work());
    }

    #[test]
    fn a_crash_or_a_lost_folder_can_be_continued() {
        let mut w = changed();
        assert!(!w.recover());
        w.enter(A).unwrap();
        assert!(w.recover());
        assert_eq!((w.status, w.unsaved), (WorktreeStatus::Free, true));
        w.lost();
        assert_eq!((w.status, w.unsaved), (WorktreeStatus::Retired, false));
        assert_eq!(w.enter(A), Ok(Entry::Create));
    }

    #[test]
    fn the_worktree_of_a_job_is_only_for_it() {
        let mut w = changed();
        w.job = Some(JobId(3));
        let taken = WorktreeError::OfJob(JobId(3));
        assert_eq!(w.enter(A), Err(taken));
        assert_eq!((w.deliver("c1"), w.retire()), (Err(taken), Err(taken)));
        w.follow_job(true, false, None);
        assert_eq!(w.status, WorktreeStatus::Busy);
        w.follow_job(false, false, Some(("c2".into(), change(3))));
        assert_eq!((w.status, w.commit()), (WorktreeStatus::Free, Some("c2")));
    }
}
