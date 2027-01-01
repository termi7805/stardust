use stardust_core::{
    Delivery, DeliveryState, DiffStat, Origin, SessionId, Snapshot, Worktree, WorktreeError,
    WorktreeId,
};
use stardust_runtime::{
    git::{Checkout as Folder, OWN, Worktree as Checkout},
    problem::describe,
};
use stardust_system::files;

use super::{sessions::shown, *};

const COMMIT_MESSAGE: &str = "Stardust session";
const FOLLOW_EVERY: Duration = Duration::from_secs(5 * 60);

pub enum WorktreeMsg {
    Created {
        worktree: WorktreeId,
    },
    Saved {
        worktree: WorktreeId,
        result: Result<(String, DiffStat)>,
    },
    Looked {
        worktree: WorktreeId,
        result: Result<Snapshot>,
    },
    Delivered {
        worktree: WorktreeId,
        respond: Responder,
        kind: DeliveryKind,
        commit: String,
        result: Result<Shipped>,
    },
    Retired {
        worktree: WorktreeId,
        result: Result<Retirement>,
    },
    Followed {
        worktree: WorktreeId,
        url: String,
        state: DeliveryState,
    },
}

pub struct Shipped {
    what: String,
    by: Option<String>,
    after: AfterDelivery,
}

enum AfterDelivery {
    Same,
    Moved,
    Replaced { ready: bool },
}

pub enum Retirement {
    Kept { tip: String, diff: DiffStat },
    Gone,
}

struct Retiring {
    discard: bool,
    started: bool,
    respond: Vec<Responder>,
}

#[derive(Default)]
pub struct Worktrees {
    all: BTreeMap<WorktreeId, Worktree>,
    next: u32,
    retiring: HashMap<WorktreeId, Retiring>,
    followed_at: Option<Instant>,
    pub unsaved: HashSet<WorktreeId>,
    pub removed: Vec<WorktreeId>,
}

impl Worktrees {
    pub fn new(saved: Vec<Worktree>, next: u32) -> Self {
        let mut worktrees = Self { next, ..Self::default() };
        for mut worktree in saved {
            if worktree.recover() {
                worktrees.unsaved.insert(worktree.id);
            }
            worktrees.all.insert(worktree.id, worktree);
        }
        worktrees
    }

    pub fn list(&self) -> Vec<Worktree> {
        self.all.values().cloned().collect()
    }

    pub fn get(&self, id: WorktreeId) -> Option<&Worktree> {
        self.all.get(&id)
    }

    pub fn busy(&self) -> bool {
        self.all.values().any(|w| w.job.is_none() && !w.at_rest())
    }

    pub fn is_retiring(&self, id: WorktreeId) -> bool {
        self.retiring.contains_key(&id)
    }

    pub fn keep_jobs(&mut self, loaded: impl Fn(JobId) -> bool) {
        self.all.retain(|_, w| w.job.is_none_or(&loaded));
    }

    fn of_job(&self, job: JobId) -> Option<WorktreeId> {
        self.all.values().find(|w| w.job == Some(job)).map(|w| w.id)
    }
}

pub(super) fn worktree_target(worktree: &Worktree) -> Target {
    Target { repo: worktree.repo.clone(), base: worktree.base_branch.clone() }
}

impl<B: Backend> Engine<B> {
    pub(super) fn worktree(&mut self, id: WorktreeId) -> Result<&mut Worktree> {
        self.worktrees.all.get_mut(&id).because(Problem::UnknownWorktree { worktree: id })
    }

    pub(super) fn worktree_changed(&mut self, id: WorktreeId) {
        let Some(worktree) = self.worktrees.all.get(&id).cloned() else { return };
        self.worktrees.unsaved.insert(id);
        self.urgent = true;
        self.broadcast(|| ServerMessage::Worktree { worktree });
    }

    pub(super) fn add_worktree(
        &mut self,
        (repo, base_branch, base): (PathBuf, String, String),
    ) -> WorktreeId {
        let path = |n| self.config.data_dir.join("worktrees").join(format!("wt-{n}"));
        let mut n = self.worktrees.next;
        while path(n).exists() {
            n += 1;
        }
        let origin =
            Origin { repo, path: path(n), branch: format!("{OWN}wt-{n}"), base_branch, base };
        self.insert_worktree(WorktreeId(n), origin, None)
    }

    pub(super) fn checkout_free(&self, repo: &Path) -> bool {
        let repo = files::real(repo).unwrap_or_else(|_| repo.into());
        let here = self.worktrees.all.values().filter(|w| w.in_place && repo.starts_with(&w.path));
        here.into_iter().all(Worktree::at_rest)
    }

    pub(super) fn use_checkout(&mut self, repo: PathBuf, folder: Folder) -> WorktreeId {
        let Folder { path, branch, head } = folder;
        let known = self.worktrees.all.values_mut().find(|w| w.in_place && w.path == path);
        if let Some(known) = known {
            if known.at_rest() && known.branch != branch {
                let diff = DiffStat::default();
                known.looked(Some(Snapshot { branch, base: head.clone(), tip: head, diff }));
            }
            let id = known.id;
            self.worktree_changed(id);
            return id;
        }
        let id = WorktreeId(self.worktrees.next);
        self.worktrees.next += 1;
        let base_branch = branch.clone();
        let origin = Origin { repo, path, branch, base_branch, base: head };
        self.worktrees.all.insert(id, Worktree::of_checkout(id, origin, now_ms()));
        self.worktree_changed(id);
        id
    }

    pub(super) fn trees_of(&self, worktree: &Worktree) -> Option<PathBuf> {
        let apart = |c| std::path::is_separator(c) || cfg!(windows) && c == ':';
        let name = worktree.path.to_string_lossy().replace(apart, "-");
        let from = name.len().saturating_sub(200);
        let name = &name[name.ceil_char_boundary(from)..];
        let trees = self.config.data_dir.join("worktrees/agentes");
        worktree.in_place.then(|| trees.join(name.trim_start_matches('-')))
    }

    fn insert_worktree(
        &mut self,
        id: WorktreeId,
        origin: Origin,
        job: Option<JobId>,
    ) -> WorktreeId {
        self.worktrees.next = id.0 + 1;
        let mut worktree = Worktree::new(id, origin, now_ms());
        worktree.job = job;
        self.worktrees.all.insert(id, worktree);
        self.worktree_changed(id);
        id
    }

    pub(super) fn worktree_msg(&mut self, msg: WorktreeMsg) {
        match msg {
            WorktreeMsg::Created { worktree } => {
                if let Ok(found) = self.worktree(worktree) {
                    found.created();
                    self.worktree_changed(worktree);
                }
            }
            WorktreeMsg::Saved { worktree, result } => self.worktree_saved(worktree, result),
            WorktreeMsg::Looked { worktree, result } => {
                if let Err(e) = &result {
                    eprintln!("stardustd: {worktree}: {}", explain(e));
                }
                if let Ok(found) = self.worktree(worktree) {
                    found.looked(result.ok());
                    self.worktree_changed(worktree);
                    self.finish_turns_in(worktree, None);
                    self.tidy(worktree);
                }
            }
            WorktreeMsg::Delivered { worktree, respond, kind, commit, result } => {
                self.worktree_delivered(worktree, respond, (kind, commit), result);
            }
            WorktreeMsg::Retired { worktree, result } => self.worktree_retired(worktree, result),
            WorktreeMsg::Followed { worktree, url, state } => {
                self.delivery_followed(worktree, &url, state);
            }
        }
    }

    pub(super) fn find_folder(&mut self, id: WorktreeId) {
        let Ok(worktree) = self.worktree(id) else { return };
        if worktree.in_place && !worktree.ready && worktree.at_rest() && worktree.path.exists() {
            worktree.found();
            self.worktree_changed(id);
        } else if worktree.ready && worktree.at_rest() && !worktree.path.exists() {
            worktree.lost();
            self.cancel_agents_in(id);
            self.stop_tasks_in(id);
            self.worktree_changed(id);
        }
    }

    pub(super) fn leave_worktree(&mut self, id: WorktreeId, session: SessionId) -> bool {
        let Ok(worktree) = self.worktree(id) else { return false };
        let last = worktree.leave(session);
        if last {
            let worktree = worktree.clone();
            let (backend, tx) = (self.backend.clone(), self.tx.clone());
            let limit = self.config.git_limit;
            spawn_local(async move {
                let msg = if worktree.in_place {
                    let work = async move { backend.look(&worktree.path).await };
                    let result = guard(limited(limit, Action::CheckCheckout, work)).await;
                    WorktreeMsg::Looked { worktree: id, result }
                } else {
                    let work = async move { save(&*backend, &worktree).await };
                    let result = guard(limited(limit, Action::SaveChanges, work)).await;
                    WorktreeMsg::Saved { worktree: id, result }
                };
                let _ = tx.send(Msg::Worktree(msg)).await;
            });
        }
        self.worktree_changed(id);
        last
    }

    fn worktree_saved(&mut self, id: WorktreeId, result: Result<(String, DiffStat)>) {
        let failed = result.as_ref().err();
        let problem = failed.map(|e| shown(&describe(e).under(Problem::NotSaved)));
        let Ok(worktree) = self.worktree(id) else { return };
        worktree.saved(result.ok());
        self.worktree_changed(id);
        self.finish_turns_in(id, problem);
        self.tidy(id);
    }

    pub(super) fn worktree_diff(&mut self, respond: Responder, id: WorktreeId) {
        let range = self.worktree(id).and_then(|w| {
            let commit = w.commit().because(WorktreeError::NoChanges.into())?.to_owned();
            Ok((worktree_target(w), w.base.clone(), commit))
        });
        match range {
            Ok((target, base, commit)) => self.send_diff(respond, target, base, commit),
            Err(e) => respond.send(Err(failure(e))),
        }
    }

    pub(super) fn deliver_worktree(
        &mut self,
        respond: Responder,
        id: WorktreeId,
        seen: &str,
        kind: DeliveryKind,
    ) {
        let title = self.sessions.title_in(id);
        let ready = self.worktree(id).and_then(|w| {
            w.deliver(seen)?;
            Ok(w.clone())
        });
        let worktree = match ready {
            Ok(worktree) => worktree,
            Err(e) => return respond.send(Err(failure(e))),
        };
        self.worktree_changed(id);
        let shipment = Shipment {
            target: worktree_target(&worktree),
            kind,
            base: worktree.base.clone(),
            commit: seen.to_owned(),
            branch: format!("{}-{}", worktree.branch, seen.get(..8).unwrap_or(seen)),
            title: title.unwrap_or_else(|| format!("Changes from {}", worktree.branch)),
            body: "Prepared by an agent in a Stardust session and reviewed by a person.\n".into(),
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        let (limit, commit) = (self.config.git_limit, seen.to_owned());
        spawn_local(async move {
            let work = async move {
                let target = shipment.target.clone();
                let by = backend.person(&target).await;
                let what = ship(&*backend, shipment, limit).await?;
                if kind == DeliveryKind::PullRequest {
                    return Ok(Shipped { what, by, after: AfterDelivery::Same });
                }
                let place = |path: &Path| fs::metadata(path).ok().map(|m| files::place(&m));
                let Worktree { path, branch, .. } = worktree;
                let before = place(&path);
                let moved = backend.reuse(&target, &path, &branch, &what);
                let moved = limited(limit, Action::UpdateWorktree, moved).await;
                if let Err(e) = &moved {
                    eprintln!("stardustd: {id}: {}", explain(e));
                }
                let after = match moved {
                    Ok(_) if before.is_some() && before == place(&path) => AfterDelivery::Moved,
                    moved => AfterDelivery::Replaced { ready: moved.is_ok() },
                };
                Ok(Shipped { what, by, after })
            };
            let result = guard(work).await;
            let msg = WorktreeMsg::Delivered { worktree: id, respond, kind, commit, result };
            let _ = tx.send(Msg::Worktree(msg)).await;
        });
    }

    fn worktree_delivered(
        &mut self,
        id: WorktreeId,
        respond: Responder,
        (kind, commit): (DeliveryKind, String),
        result: Result<Shipped>,
    ) {
        let Ok(worktree) = self.worktree(id) else { return };
        let reply = match result {
            Ok(Shipped { what, by, after }) => {
                let what = clip(&visible_line(&what), 500);
                let by = by.map(|by| clip(&visible_line(&by), 100));
                match after {
                    AfterDelivery::Same => {}
                    AfterDelivery::Moved => worktree.restart_from(what.clone(), true),
                    AfterDelivery::Replaced { ready } => {
                        worktree.restart_from(what.clone(), ready);
                        worktree.unprepared = true;
                    }
                }
                let notice = match kind {
                    DeliveryKind::Merge => {
                        let base = worktree.base_branch.clone();
                        Notice::Merged { base, commit: what.clone() }
                    }
                    DeliveryKind::PullRequest => Notice::PullRequest { url: what.clone() },
                };
                worktree.delivered(Some(Delivery::new(kind, commit, what, by, now_ms())));
                if matches!(after, AfterDelivery::Replaced { .. }) {
                    self.cancel_agents_in(id);
                    self.stop_tasks_in(id);
                }
                self.event(id, EventKind::Merged, notice.clone());
                self.tell_sessions_in(id, &notice);
                Ok(Reply::Done)
            }
            Err(e) => {
                worktree.delivered(None);
                Err(clipped(&failure(e).under(Problem::NotDelivered)))
            }
        };
        self.worktree_changed(id);
        respond.send(reply);
        self.tidy(id);
    }

    pub(super) fn retire_worktree(&mut self, respond: Responder, id: WorktreeId, discard: bool) {
        if let Some(retiring) = self.worktrees.retiring.get_mut(&id)
            && retiring.discard == discard
        {
            return retiring.respond.push(respond);
        }
        self.find_folder(id);
        if let Err(e) = self.start_retiring(id, discard) {
            return respond.send(Err(failure(e)));
        }
        if let Some(retiring) = self.worktrees.retiring.get_mut(&id) {
            retiring.respond.push(respond);
        }
        self.retire_now(id);
    }

    fn start_retiring(&mut self, id: WorktreeId, discard: bool) -> Result<()> {
        self.worktree(id)?.retire()?;
        let retiring = Retiring { discard, started: false, respond: vec![] };
        self.worktrees.retiring.insert(id, retiring);
        self.worktree_changed(id);
        Ok(())
    }

    pub(super) fn retire_now(&mut self, id: WorktreeId) {
        let (agents, tasks) = (self.cancel_agents_in(id), self.stop_tasks_in(id));
        if agents || tasks {
            return;
        }
        let Some(retiring) = self.worktrees.retiring.get_mut(&id).filter(|r| !r.started) else {
            return;
        };
        retiring.started = true;
        let discard = retiring.discard;
        let worktree = self.worktrees.all[&id].clone();
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        let limit = self.config.git_limit;
        spawn_local(async move {
            let work = async move { retire(&*backend, worktree, discard).await };
            let result = guard(limited(limit, Action::RetireWorktree, work)).await;
            let msg = WorktreeMsg::Retired { worktree: id, result };
            let _ = tx.send(Msg::Worktree(msg)).await;
        });
    }

    fn worktree_retired(&mut self, id: WorktreeId, result: Result<Retirement>) {
        let retiring = self.worktrees.retiring.remove(&id);
        let used = self.sessions.any_in(id);
        let Ok(worktree) = self.worktree(id) else { return };
        let mut forget = false;
        let reply = match result {
            Ok(Retirement::Kept { tip, diff }) => {
                (worktree.tip, worktree.diff) = (tip, diff);
                worktree.retired(true);
                self.event(id, EventKind::System, Notice::RetiredKeepingBranch);
                Ok(Reply::Done)
            }
            Ok(Retirement::Gone) => {
                worktree.discarded();
                forget = !used;
                self.event(id, EventKind::System, Notice::Retired);
                Ok(Reply::Done)
            }
            Err(e) => {
                worktree.retired(false);
                let problem = Problem::NotRetired { path: (&worktree.path).into() };
                let error = clipped(&failure(e).under(problem));
                self.event(id, EventKind::Fault, Notice::Failed(error.clone()));
                Err(error)
            }
        };
        if forget {
            self.forget_worktree(id);
        } else {
            self.worktree_changed(id);
        }
        for respond in retiring.into_iter().flat_map(|r| r.respond) {
            respond.send(reply.clone());
        }
    }

    fn forget_worktree(&mut self, id: WorktreeId) {
        self.worktrees.all.remove(&id);
        self.worktrees.unsaved.remove(&id);
        self.worktrees.removed.push(id);
        self.urgent = true;
        self.broadcast(|| ServerMessage::WorktreeRemoved { worktree: id });
    }

    pub(super) fn tidy(&mut self, id: WorktreeId) {
        let Some(worktree) = self.worktrees.get(id) else { return };
        let useless = worktree.job.is_none()
            && worktree.at_rest()
            && !worktree.keeps_work()
            && !self.sessions.any_in(id);
        if useless && worktree.in_place {
            self.forget_worktree(id);
        } else if useless && self.start_retiring(id, false).is_ok() {
            self.retire_now(id);
        }
    }

    pub(super) fn tidy_all(&mut self) {
        for id in self.worktrees.all.keys().copied().collect::<Vec<_>>() {
            self.tidy(id);
        }
    }

    pub(super) fn follow_deliveries(&mut self) {
        let recent = |at: Instant| at.elapsed() < FOLLOW_EVERY;
        if self.subscribers.is_empty() || self.worktrees.followed_at.is_some_and(recent) {
            return;
        }
        self.worktrees.followed_at = Some(Instant::now());
        let mut open = vec![];
        for w in self.worktrees.all.values() {
            let waiting = w.deliveries.iter().filter(|d| d.state == DeliveryState::Open);
            open.extend(waiting.map(|d| (w.id, worktree_target(w), d.result.clone())));
        }
        if open.is_empty() {
            return;
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            for (worktree, target, url) in open {
                let state = backend.pull_request_state(&target, &url);
                match limited(READ_LIMIT, Action::AskGithub, state).await {
                    Ok(state) => {
                        let msg = WorktreeMsg::Followed { worktree, url, state };
                        let _ = tx.send(Msg::Worktree(msg)).await;
                    }
                    Err(e) => eprintln!("stardustd: {worktree}: {url}: {}", explain(&e)),
                }
            }
        });
    }

    fn delivery_followed(&mut self, id: WorktreeId, url: &str, state: DeliveryState) {
        let Ok(worktree) = self.worktree(id) else { return };
        let mut same = worktree.deliveries.iter_mut().filter(|d| d.result == url);
        if !same.any(|d| d.follow(state)) {
            return;
        }
        let url = url.to_owned();
        let (kind, notice) = match state {
            DeliveryState::Merged => (EventKind::Merged, Notice::PullRequestMerged { url }),
            DeliveryState::Closed => (EventKind::Cancelled, Notice::PullRequestClosed { url }),
            DeliveryState::Open => (EventKind::Retry, Notice::PullRequestReopened { url }),
        };
        self.worktree_changed(id);
        self.event(id, kind, notice);
        self.tidy(id);
    }

    pub(super) fn job_delivered(&mut self, job: JobId, delivery: Delivery) {
        let Some(id) = self.worktrees.of_job(job) else { return };
        if let Some(worktree) = self.worktrees.all.get_mut(&id) {
            worktree.delivered(Some(delivery));
            self.worktree_changed(id);
        }
    }

    pub(super) fn job_worktree(&mut self, job: JobId) {
        let Some(record) = self.records.get_mut(&job) else { return };
        let old = record.delivered.take();
        if old.is_some() {
            self.unsaved.insert(job);
        }
        let Some(record) = self.records.get(&job) else { return };
        let wf = &record.job;
        let gate = wf.nodes.iter().rev().find(|n| wf.delivers_on_approve(&n.spec.id));
        let Some(last) = gate.or(wf.nodes.last()) else { return };
        let base = record.base.clone().unwrap_or_default();
        let running = wf.nodes.iter().any(|n| n.status == NodeStatus::Running);
        let work = last.commit.clone().map(|commit| (commit, last.diff));
        let origin = Origin {
            repo: wf.spec.repo.clone(),
            path: self.node_worktree(wf, &last.spec.id),
            branch: branch(job, &last.spec.id),
            base_branch: wf.spec.base_branch.clone(),
            base: base.clone(),
        };
        let (kind, at) = (wf.spec.delivery, last.ended_at.unwrap_or(wf.created_at));
        let old = old.zip(last.commit.clone());
        let old = old.map(|(what, commit)| Delivery::new(kind, commit, what, None, at));
        let delivering = self.delivering.contains(&job);
        let id = match self.worktrees.of_job(job) {
            Some(id) => id,
            None => self.insert_worktree(WorktreeId(self.worktrees.next), origin, Some(job)),
        };
        let worktree = self.worktrees.all.get_mut(&id).expect("existe");
        let before = worktree.clone();
        worktree.base = base;
        if worktree.deliveries.is_empty() {
            worktree.deliveries.extend(old);
        }
        worktree.ready = worktree.path.exists() && worktree.deliveries.is_empty();
        worktree.follow_job(running, delivering, work);
        if *worktree != before {
            self.worktree_changed(id);
        }
    }

    pub(super) fn forget_job_worktree(&mut self, job: JobId) {
        if let Some(id) = self.worktrees.of_job(job) {
            self.forget_worktree(id);
        }
    }
}

async fn save<B: Backend>(backend: &B, worktree: &Worktree) -> Result<(String, DiffStat)> {
    let target = worktree_target(worktree);
    let checkout = Checkout {
        path: worktree.path.clone(),
        branch: worktree.branch.clone(),
        base: worktree.tip.clone(),
    };
    let saved = backend.commit(&target, &checkout, COMMIT_MESSAGE).await?;
    let diff = backend.diff_stat(&target, &worktree.base, &saved.commit).await?;
    Ok((saved.commit, diff))
}

async fn retire<B: Backend>(
    backend: &B,
    mut worktree: Worktree,
    discard: bool,
) -> Result<Retirement> {
    if worktree.ready && !discard {
        let saved = save(backend, &worktree).await?;
        worktree.saved(Some(saved));
    }
    let target = worktree_target(&worktree);
    let Worktree { path, branch, .. } = &worktree;
    if discard || !worktree.keeps_work() {
        backend.remove(&target, path, branch).await?;
        return Ok(Retirement::Gone);
    }
    backend.retire(&target, path, branch).await?;
    Ok(Retirement::Kept { tip: worktree.tip, diff: worktree.diff })
}
