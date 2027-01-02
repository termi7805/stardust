use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    ops::{BitOr, BitOrAssign, Range},
    path::{Path, PathBuf},
    rc::Rc,
};

use stardust_core::watch::Group;
use stardust_core::{
    Attention, AttentionKind, Backend, Delivery, DeliveryKind, Engine, Event, Failure, FixLoop,
    Job, JobId, JobStatus, Node, NodeId, NodeKind, NodeStatus, PermissionMode, Place, Problem,
    Project, ProjectDefaults, ProjectId, Queue, QueueChange, SecurityDefault, SessionId, Subject,
    UsageRead, Worktree, WorktreeId,
    protocol::{
        AgentCommand, AgentCommands, BackendInfo, Branch, CloneStage, Command, ModelInfo, Reply,
        ServerMessage, System,
    },
    run::{Abilities, Content, Id, Order, Outcome, Outline, Run, RunId, Transcript, Write},
    valid_effort,
};

use crate::{
    agent::{Limits, agent},
    attach::Message,
    client::{Incoming, Link, SUBSCRIBE_ID, Status},
    comments::{Anchor, Comment, Comments, MAX_COMMENTS, Placed},
    diff::DiffText,
    log::LogStore,
    output,
    talk::{Session, SessionStatus, Talk, clean_call},
    text::{BLOCK_CHARS, LINE_CHARS, Live, NAME_CHARS, clean, clean_block, live, now_ms, reveal},
};

mod clone;
mod external;
mod manage;
mod permits;
mod tasks;
mod terminals;
mod watched;

pub use clone::Cloning;
pub use external::{Decision, Outside, program};
pub use manage::Deed;
use permits::Permits;
pub use permits::{Grant, Held, Permit, Wish, no_sandbox};
pub use tasks::DockTab;
use tasks::Tasks;
use terminals::Terminals;
pub use terminals::{Owner, TerminalId};
#[cfg(test)]
pub use watched::watched_sample;
pub use watched::{folder_name, hour, short_branch, watched_name, watched_program, watched_title};

pub const MAX_EVENTS: usize = 1000;
const USAGE_GLANCE_MS: u64 = 5 * 60 * 1000;
const USAGE_LOOK_MS: u64 = 60 * 1000;

pub type NodeKey = (JobId, NodeId);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes(u32);

impl Changes {
    pub const JOBS: Self = Self(1);
    pub const EVENTS: Self = Self(1 << 1);
    pub const SYSTEM: Self = Self(1 << 2);
    pub const STATUS: Self = Self(1 << 3);
    pub const VIEW: Self = Self(1 << 4);
    pub const DIFF: Self = Self(1 << 5);
    pub const LOG: Self = Self(1 << 6);
    pub const NOTICE: Self = Self(1 << 7);
    pub const COPIED: Self = Self(1 << 8);
    pub const CLOCK: Self = Self(1 << 9);

    pub const USAGE: Self = Self(1 << 10);
    pub const SESSIONS: Self = Self(1 << 11);
    pub const PROJECTS: Self = Self(1 << 13);
    pub const TALK: Self = Self(1 << 12);
    pub const ATTENDED: Self = Self(1 << 14);
    pub const ALERTS: Self = Self(1 << 15);
    pub const COMMENTS: Self = Self(1 << 16);
    pub const DOCK: Self = Self(1 << 17);
    pub const OUTPUT: Self = Self(1 << 18);

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Changes {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Changes {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Welcome,
    Home,
    Work,
    Workflow,
    Session(SessionId),
    External(u32),
    Watched(u32),
    NewSession,
    Project(ProjectId),
    NewProject,
    Settings,
    Stardome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    None,
    Open,
    Made,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Talk,
    Graph,
    Activity,
    Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    Stop,
    Discard,
}

pub struct Groups<'a> {
    pub needs: Vec<(&'a Job, Attention)>,
    pub running: Vec<&'a Job>,
    pub done: Vec<&'a Job>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Session(SessionId),
    Job(JobId),
    External(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Turn,
    Failed,
    Limit,
    Unprepared,
    Decide,
    Review,
    Finished,
    Permission,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub target: Target,
    pub title: String,
    pub reason: Reason,
}

pub enum DiffState {
    Loading,
    Ready { text: Rc<RefCell<DiffText>>, truncated: bool },
    Failed(Live),
    Outdated,
}

pub struct Diff {
    pub node: NodeKey,
    pub commit: String,
    pub state: DiffState,
    pub accept_truncated: bool,
}

pub type Shown = (String, Rc<RefCell<DiffText>>, bool);

pub struct Open {
    pub id: SessionId,
    pub conversation: Option<Talk>,
    pub queue: Option<Queue>,
    pub diff: Option<Shown>,
    pub inside: Vec<Inside>,
    reading: Option<String>,
}

#[derive(Clone)]
pub struct Inside {
    pub id: Id,
    pub detail: String,
    pub conversation: Option<Talk>,
    pub offered: bool,
}

impl Open {
    pub fn talk(&self) -> Option<&Transcript> {
        let talk = match self.inside.last() {
            Some(inside) => inside.conversation.as_ref(),
            None => self.conversation.as_ref(),
        };
        talk.map(Talk::said)
    }

    fn following(&self) -> impl Iterator<Item = Id> {
        let inside = self.inside.last().map(|inside| inside.id.clone());
        [Id::chat()].into_iter().chain(inside)
    }

    fn talk_mut(&mut self, step: &Id) -> Option<&mut Talk> {
        if *step == Id::chat() {
            return self.conversation.as_mut();
        }
        self.inside.last_mut().filter(|inside| inside.id == *step)?.conversation.as_mut()
    }

    pub fn ended(&self) -> Option<bool> {
        let inside = self.inside.last()?;
        let above = self.inside.iter().rev().skip(1).map(|inside| inside.conversation.as_ref());
        let mut above = above.chain([self.conversation.as_ref()]).flatten().map(Talk::said);
        let step = above.find_map(|talk| step(talk, &inside.id));
        match step {
            Some((_, ended)) => ended,
            None => {
                let ended = inside.conversation.as_ref()?.said().turns.back()?.ended?;
                Some(ended.outcome != Outcome::Done)
            }
        }
    }
}

fn step<'a>(talk: &'a Transcript, wanted: &Id) -> Option<(&'a str, Option<bool>)> {
    let entry = talk.entries.iter().rev().find(|entry| entry.id == *wanted)?;
    match &entry.content {
        Content::Tool(call) => Some((&call.detail[..], call.failed())),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gate {
    pub key: NodeKey,
    pub commit: String,
    pub base: String,
    pub folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    None,
    NeedsDiff,
    NeedsAccept,
    Offline,
    Sent,
    Ready { node: NodeKey, commit: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Create {
    #[default]
    Idle,
    Sending,
    Failed(Live),
    Created,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub error: bool,
    pub text: Live,
}

enum Pending {
    Approve { node: NodeKey },
    Diff { node: NodeKey, commit: String },
    Log { source: (NodeKey, u32), start: u64 },
    Output(output::Source),
    Answer { node: NodeKey },
    Discard { job: JobId },
    Copy { session: SessionId, step: Id },
    Quiet,
    CreateProject,
    CloneProject,
    CancelClone,
    Branches { place: Place },
    OpenSession,
    Backends,
    Models { backend: Backend },
    Usage { backend: Backend },
    Talk { session: SessionId, step: Id },
    Tools { source: (NodeKey, u32) },
    Say { session: SessionId, message: Message, after: u64, queued: u32 },
    EditQueued { session: SessionId, text: String },
    SessionDiff { session: SessionId, commit: String },
    Engine { session: SessionId, before: Engine },
    Outside { run: u32, step: Id, attempt: u32 },
    SayOutside { run: u32, step: Id, text: String },
    Decide(Decision),
    Permit((RunId, Id)),
    Action(Live),
}

#[derive(Default)]
pub struct Meter {
    pub read: Option<UsageRead>,
    pub reading: bool,
    pub error: Option<Live>,
    tried_at: u64,
}

pub enum Offer {
    Reading,
    Ready(Vec<ModelInfo>),
    Failed(Live),
}

struct Followed {
    source: (NodeKey, u32),
    calls: Option<Talk>,
}

struct Unsure {
    session: SessionId,
    message: Message,
    after: u64,
    queued: u32,
}

pub struct Branches {
    pub place: Place,
    pub current: Option<String>,
    pub list: Vec<Branch>,
    pub note: Option<Live>,
}

pub struct Model {
    link: Link,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    changes: Changes,
    pub status: Status,
    pub replaced: bool,
    pub asks_restart: bool,
    pub jobs: Vec<Job>,
    pub events: VecDeque<Event>,
    pub system: Option<System>,
    pub projects: Vec<Project>,
    pub security: SecurityDefault,
    pub default_mode: PermissionMode,
    permits: Permits,
    pub sessions: Vec<Session>,
    pub externals: Vec<Run>,
    pub watched: Vec<Group>,
    pub watch_texts: bool,
    chosen_run: Option<u32>,
    unfolded: HashSet<(u32, u32)>,
    pub worktrees: Vec<Worktree>,
    pub place: Option<(WorktreeId, Option<Engine>)>,
    pub carried: Option<PermissionMode>,
    pub unstarted: Option<Failure>,
    pub backends: Option<Vec<BackendInfo>>,
    pub models: HashMap<Backend, Offer>,
    commands: Vec<AgentCommands>,
    pub usage: HashMap<Backend, Meter>,
    pub branches: Option<Branches>,
    pub open: Option<Open>,
    outside: Option<Outside>,
    chosen_step: Option<Id>,
    decided: Vec<Decision>,
    pub unsaid: Vec<(u32, Id, String)>,
    pub starting: Create,
    pub creating: Create,
    pub cloning: Option<Cloning>,
    pub unsent: Vec<(SessionId, Message)>,
    unsure: Vec<Unsure>,
    pub arrived: Vec<(SessionId, Message)>,
    pub view: View,
    pub viewing: bool,
    choice: Choice,
    pub reviewed: bool,
    tab: Tab,
    aside: Option<Tab>,
    can: HashMap<RunId, Abilities>,
    beside: HashSet<SessionId>,
    pub active: Option<JobId>,
    pub selected: Option<NodeKey>,
    follow: bool,
    pub diff: Option<Diff>,
    approving: Vec<(NodeKey, String)>,
    pub log: LogStore,
    tasks: Tasks,
    terminals: Terminals,
    tools: Option<Followed>,
    answering: Vec<NodeKey>,
    pub notice: Option<Notice>,
    pub confirming: Option<(JobId, Loss)>,
    discarding: Vec<JobId>,
    pub attended: BTreeSet<SessionId>,
    comments: Comments,
    pub alerts: Vec<Alert>,
    pub copied: Option<String>,
}

impl Model {
    pub fn new(link: Link) -> Self {
        Self {
            link,
            next_id: SUBSCRIBE_ID + 1,
            pending: HashMap::new(),
            changes: Changes::default(),
            status: Status::Connecting,
            replaced: false,
            asks_restart: false,
            jobs: vec![],
            events: VecDeque::new(),
            system: None,
            projects: vec![],
            security: SecurityDefault::default(),
            default_mode: match cfg!(all(windows, not(test))) {
                true => PermissionMode::Ask,
                false => PermissionMode::default(),
            },
            permits: Permits::default(),
            sessions: vec![],
            externals: vec![],
            watched: vec![],
            watch_texts: false,
            chosen_run: None,
            unfolded: HashSet::new(),
            worktrees: vec![],
            place: None,
            carried: None,
            unstarted: None,
            open: None,
            outside: None,
            chosen_step: None,
            decided: vec![],
            unsaid: vec![],
            starting: Create::Idle,
            creating: Create::Idle,
            cloning: None,
            backends: None,
            models: HashMap::new(),
            commands: vec![],
            usage: HashMap::new(),
            branches: None,
            unsent: vec![],
            unsure: vec![],
            arrived: vec![],
            view: View::Welcome,
            viewing: false,
            choice: Choice::None,
            reviewed: false,
            tab: Tab::Talk,
            aside: None,
            can: HashMap::new(),
            beside: HashSet::new(),
            active: None,
            selected: None,
            follow: true,
            diff: None,
            approving: vec![],
            log: LogStore::default(),
            tasks: Tasks::default(),
            terminals: Terminals::default(),
            tools: None,
            answering: vec![],
            notice: None,
            confirming: None,
            discarding: vec![],
            attended: BTreeSet::new(),
            comments: Comments::default(),
            alerts: vec![],
            copied: None,
        }
    }

    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.iter().find(|w| w.id == id)
    }

    pub fn node(&self, key: &NodeKey) -> Option<&Node> {
        self.job(key.0)?.node(&key.1).ok()
    }

    pub fn active_job(&self) -> Option<&Job> {
        self.job(self.active?)
    }

    pub fn gate(&self) -> Option<Gate> {
        let (job, node) = self.selection()?;
        let waits = node.spec.kind == NodeKind::Gate && node.status == NodeStatus::Checkpoint;
        Some(Gate {
            key: (job.id, node.spec.id.clone()),
            commit: node.commit.clone().filter(|_| waits)?,
            base: self.worktree_of(job.id)?.base.clone(),
            folder: self.phase_folder()?,
        })
    }

    pub fn phase_folder(&self) -> Option<PathBuf> {
        let (job, node) = self.selection()?;
        let last = self.worktree_of(job.id)?;
        Some(last.path.with_file_name(job.folder_of(&node.spec.id).as_str()))
    }

    pub fn can(&self, run: impl Into<RunId>) -> Abilities {
        self.can.get(&run.into()).copied().unwrap_or_default()
    }

    fn enable(&mut self, run: &Run) -> bool {
        let can = if run.connected() { run.can() } else { Abilities::default() };
        self.can.insert(run.id(), can);
        self.read_permits(run)
    }

    pub fn run(&self) -> Option<RunId> {
        match self.view {
            View::Workflow => self.active.map(RunId::from),
            View::Session(id) => Some(id.into()),
            View::External(id) => Some(RunId::External(id)),
            _ => None,
        }
    }

    pub fn tabs(&self) -> Vec<Tab> {
        let any = |found: bool, tab| found.then_some(tab);
        let extra = match self.view {
            View::Session(_) => {
                let open = self.open.as_ref();
                let used = open.and_then(Open::talk).is_some_and(|talk| {
                    talk.entries.iter().any(|entry| matches!(entry.content, Content::Tool(_)))
                });
                [None, any(used, Tab::Activity), None]
            }
            View::Workflow => {
                let nodes = self.active_job().map_or(&[][..], |job| &job.nodes);
                let has = |tab| any(nodes.iter().any(|n| step_tabs(n).contains(&tab)), tab);
                [Some(Tab::Graph), has(Tab::Activity), has(Tab::Changes)]
            }
            View::External(_) => {
                let steps = self.external_shown().map_or(0, |(_, run)| run.steps().len());
                [any(steps > 1, Tab::Graph), None, None]
            }
            _ => return vec![],
        };
        [Some(Tab::Talk)].into_iter().chain(extra).flatten().collect()
    }

    pub fn tab(&self) -> Tab {
        let known = self.tab == Tab::Changes && self.compared() || self.tabs().contains(&self.tab);
        if known { self.tab } else { Tab::Talk }
    }

    pub fn compared(&self) -> bool {
        matches!(self.view, View::Session(_))
            && self.open.as_ref().is_some_and(|open| open.diff.is_some())
    }

    pub fn expanded(&self) -> bool {
        !self.viewing && self.compared() && self.tab() == Tab::Changes
    }

    pub fn aside(&self) -> Option<Tab> {
        let (_, node) = self.selection()?;
        let tab = self.aside.filter(|_| self.view == View::Workflow && self.tab() == Tab::Graph)?;
        Some(if step_tabs(node).contains(&tab) { tab } else { Tab::Talk })
    }

    fn step_tab(&self) -> Option<Tab> {
        match self.tab() {
            _ if self.view != View::Workflow => None,
            Tab::Graph => self.aside(),
            tab => Some(tab),
        }
    }

    fn worktree_of(&self, job: JobId) -> Option<&Worktree> {
        self.worktrees.iter().find(|worktree| worktree.job == Some(job))
    }

    pub fn delivery_of(&self, job: JobId) -> Option<&Delivery> {
        self.worktree_of(job)?.deliveries.last()
    }

    pub fn selection(&self) -> Option<(&Job, &Node)> {
        let (id, node) = self.selected.as_ref()?;
        let job = self.job(*id)?;
        Some((job, job.node(node).ok()?))
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn worktree(&self, id: WorktreeId) -> Option<&Worktree> {
        self.worktrees.iter().find(|w| w.id == id)
    }

    pub fn copies(&self, repo: &Path) -> Vec<PathBuf> {
        let apart = self.worktrees.iter().filter(|w| w.repo == repo).map(|w| w.path.clone());
        apart.chain([repo.to_owned()]).collect()
    }

    pub fn repo(&self) -> Option<PathBuf> {
        match self.view {
            View::Session(id) => Some(self.worktree(self.session(id)?.worktree)?.repo.clone()),
            View::Workflow => Some(self.active_job()?.spec.repo.clone()),
            _ => None,
        }
    }

    pub fn commands(&self, backend: Backend, repo: &Path) -> Vec<&AgentCommand> {
        let lists: Vec<_> = self.commands.iter().filter(|c| c.backend == backend).collect();
        if let Some(own) = lists.iter().find(|c| c.repo == repo) {
            return own.commands.iter().collect();
        }
        let [others @ .., last] = &lists[..] else { return vec![] };
        if others.is_empty() {
            return vec![];
        }
        let common = |command: &&AgentCommand| others.iter().all(|c| c.commands.contains(command));
        last.commands.iter().filter(common).collect()
    }

    pub fn project_of(&self, repo: &Path) -> Option<ProjectId> {
        self.projects.iter().find(|p| p.owns(repo)).map(|p| p.id)
    }

    fn sessions_in(&self, project: Option<ProjectId>) -> impl Iterator<Item = &Session> {
        self.sessions.iter().rev().filter(move |s| {
            let worktree = self.worktree(s.worktree);
            worktree.and_then(|w| self.project_of(&w.repo)) == project
        })
    }

    pub fn sessions_of(&self, project: Option<ProjectId>) -> impl Iterator<Item = &Session> {
        self.sessions_in(project).filter(|s| !s.archived)
    }

    pub fn archived_of(&self, project: Option<ProjectId>) -> impl Iterator<Item = &Session> {
        self.sessions_in(project).filter(|s| s.archived)
    }

    pub fn jobs_of(&self, project: Option<ProjectId>) -> impl Iterator<Item = &Job> {
        self.jobs.iter().rev().filter(move |job| self.project_of(&job.spec.repo) == project)
    }

    pub fn pending_sessions(&self) -> impl Iterator<Item = &Session> {
        let pending = |s: &&Session| {
            let turn = s.status.waiting() && !self.attended.contains(&s.id);
            (turn || self.setup_waits(s.id)) && !s.archived
        };
        self.sessions.iter().rev().filter(pending)
    }

    pub fn pending(&self) -> usize {
        let asked = self.permits().len() + self.groups().needs.len();
        asked + self.pending_sessions().count() + self.external_needs().count()
    }

    pub fn offer_reviews(&mut self, on: bool) {
        self.reviewed = on;
        self.changes |= Changes::SESSIONS;
    }

    pub fn attend(&mut self, session: SessionId) {
        if self.attended.insert(session) {
            self.changes |= Changes::ATTENDED | Changes::SESSIONS;
        }
    }

    fn unattend(&mut self, gone: impl Fn(&Self, SessionId) -> bool) {
        let old = self.attended.len();
        let mut attended = std::mem::take(&mut self.attended);
        attended.retain(|id| !gone(self, *id));
        self.attended = attended;
        if self.attended.len() != old {
            self.changes |= Changes::ATTENDED | Changes::SESSIONS;
        }
    }

    pub fn comments(&self) -> &Comments {
        &self.comments
    }

    pub fn recall(&mut self, comments: Comments) {
        self.comments = comments;
    }

    pub fn comments_of(&self, session: SessionId) -> &[Comment] {
        self.comments.of(session)
    }

    fn commented(&mut self, changed: bool) {
        if changed {
            self.changes |= Changes::COMMENTS;
        }
    }

    pub fn can_comment(&mut self, session: SessionId) -> bool {
        let fits = self.comments_of(session).len() < MAX_COMMENTS;
        if !fits {
            self.fail(live!(comments.too_many, max = MAX_COMMENTS));
        }
        fits
    }

    pub fn comment(&mut self, session: SessionId, anchor: Anchor, text: String) {
        let known = self.open.as_ref().filter(|open| open.id == session);
        let diff = known.and_then(|open| open.diff.as_ref()).map(|(_, text, _)| text.clone());
        let nothing = Rc::new(RefCell::new(DiffText::parse("")));
        self.comments.add(session, anchor, text, &diff.unwrap_or(nothing).borrow());
        self.commented(true);
    }

    pub fn edit_comment(&mut self, session: SessionId, id: u32, text: String) -> bool {
        let found = self.comments.edit(session, id, text);
        self.commented(found);
        found
    }

    pub fn remove_comments(&mut self, session: SessionId, gone: impl Fn(&Comment) -> bool) {
        let changed = self.comments.remove(session, gone);
        self.commented(changed);
    }

    pub fn place_comments(&mut self, session: SessionId, written: &str) -> String {
        let Placed { text, left_out } = self.comments.place(session, written);
        if left_out > 0 {
            self.inform(live!(comments.left_out, n = left_out));
        }
        self.commented(true);
        text
    }

    fn follow_comments(&mut self, session: SessionId) {
        let Some(open) = self.open.as_ref().filter(|open| open.id == session) else { return };
        let changed = match &open.diff {
            Some((_, text, _)) => self.comments.follow(session, &text.borrow()),
            None => self.comments.follow(session, &DiffText::parse("")),
        };
        self.commented(changed);
    }

    fn alert(&mut self, target: Target, title: &str, reason: Reason) {
        self.alerts.push(Alert { target, title: title.to_owned(), reason });
        self.changes |= Changes::ALERTS;
    }

    fn session_alert(&mut self, new: &Session) {
        let worked = |s: &Session| s.status == SessionStatus::Working;
        if !self.session(new.id).is_some_and(worked) {
            return;
        }
        let reason = match new.status {
            SessionStatus::Working | SessionStatus::Stopped => return,
            SessionStatus::Done => Reason::Turn,
            SessionStatus::Failed => Reason::Failed,
            SessionStatus::Limit => Reason::Limit,
        };
        self.alert(Target::Session(new.id), &new.title, reason);
    }

    fn job_alert(&mut self, new: &Job) {
        let Some(old) = self.job(new.id) else { return };
        let before = old.attentions();
        let known = |a: &Attention| before.iter().any(|b| (&b.node, b.kind) == (&a.node, a.kind));
        let asks = new.attentions();
        let now = asks.iter().find(|a| !known(a)).map(|a| (&a.node, a.kind));
        let finished = |job: &Job| job.status() == JobStatus::Completed;
        let reason = match &now {
            Some((node, _)) if new.node(node).is_ok_and(|n| stopped(n) || rejected(n)) => return,
            Some((_, AttentionKind::Decide)) => Reason::Decide,
            Some((_, AttentionKind::Review)) => Reason::Review,
            Some((_, AttentionKind::Repair)) => Reason::Failed,
            None if asks.is_empty() && finished(new) && !finished(old) => Reason::Finished,
            None => return,
        };
        self.alert(Target::Job(new.id), &new.spec.name, reason);
    }

    pub fn worktrees_of(&self, repo: &Path) -> impl Iterator<Item = &Worktree> {
        self.worktrees.iter().rev().filter(move |w| w.repo == repo)
    }

    pub fn subject(&self, subject: &Subject) -> Option<String> {
        match subject {
            Subject::System => None,
            Subject::Run { run, .. } => {
                let name = match run {
                    RunId::Session(id) => self.session(*id).map(|s| s.title.clone()),
                    RunId::Workflow(id) => self.job(*id).map(|j| j.spec.name.clone()),
                    RunId::External(id) => self.external(*id).map(|r| clean(r.title(), NAME_CHARS)),
                };
                Some(name.unwrap_or_else(|| run.to_string()))
            }
            Subject::Worktree { worktree } => {
                let branch = self.worktree(*worktree).map(|w| w.branch.clone());
                Some(branch.unwrap_or_else(|| worktree.to_string()))
            }
        }
    }

    pub fn open_one(&self) -> Option<(&Session, &Open)> {
        let open = self.open.as_ref()?;
        Some((self.session(open.id)?, open))
    }

    pub fn online(&self) -> bool {
        self.status == Status::Online
    }

    pub fn service(&self) -> Option<u32> {
        self.link.service()
    }

    pub fn anything_running(&self) -> bool {
        self.jobs.iter().flat_map(|w| &w.nodes).any(|n| n.status == NodeStatus::Running)
    }

    pub fn agents_working(&self) -> usize {
        let talking = self.sessions.iter().filter(|s| s.status == SessionStatus::Working).count();
        self.system.map_or(0, |s| s.running_nodes as usize) + talking
    }

    pub fn problem(&self, backend: Backend) -> Option<&Failure> {
        let backends = self.backends.as_ref()?;
        backends.iter().find(|b| b.backend == backend)?.session_problem.as_ref()
    }

    pub fn groups(&self) -> Groups<'_> {
        let mut groups = Groups { needs: vec![], running: vec![], done: vec![] };
        for wf in &self.jobs {
            let asks = wf.attentions();
            match asks.is_empty() {
                false => groups.needs.extend(asks.into_iter().map(|attention| (wf, attention))),
                true if wf.status() == JobStatus::Completed => groups.done.push(wf),
                true => groups.running.push(wf),
            }
        }
        let stopped = |w: &Job, a: &Attention| w.node(&a.node).is_ok_and(stopped);
        groups.needs.sort_by_key(|(w, a)| (a.kind, stopped(w, a), a.since));
        groups.done.sort_by_key(|w| Reverse(ended_at(w)));
        groups
    }

    pub fn answering(&self, key: &NodeKey) -> bool {
        self.answering.contains(key)
    }

    pub fn discarding(&self, id: JobId) -> bool {
        self.discarding.contains(&id)
    }

    pub fn receive(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Status(status) => self.set_status(status),
            Incoming::Message(message) => {
                self.message(message);
                self.drop_terminals();
            }
            Incoming::Replaced(pid) => {
                if self.online() && self.link.service() == Some(pid) {
                    self.replaced = true;
                    self.changes |= Changes::STATUS;
                }
            }
        }
    }

    fn set_status(&mut self, status: Status) {
        if self.status == status {
            return;
        }
        if self.online() {
            for (_, pending) in std::mem::take(&mut self.pending) {
                match pending {
                    Pending::OpenSession => {
                        self.starting = Create::Failed(live!(link.dropped));
                    }
                    Pending::CreateProject => {
                        self.creating = Create::Failed(live!(link.dropped));
                        self.changes |= Changes::PROJECTS;
                    }
                    Pending::Say { session, message, after, queued } => {
                        self.unsent.push((session, message.clone()));
                        self.unsure.push(Unsure { session, message, after, queued });
                        self.changes |= Changes::TALK;
                        self.fail(live!(toast.dropped_while_sending));
                    }
                    Pending::EditQueued { session, text } => {
                        self.give_back(session, text);
                        self.fail(live!(link.dropped));
                    }
                    Pending::SayOutside { run, step, text } => {
                        self.unsaid.push((run, step, text));
                        self.changes |= Changes::TALK;
                        self.fail(live!(toast.dropped_while_sending));
                    }
                    Pending::CloneProject => self.clone_lost(),
                    Pending::Copy { .. } => self.fail(live!(link.dropped)),
                    Pending::Usage { backend } => {
                        self.usage.entry(backend).or_default().reading = false;
                        self.changes |= Changes::USAGE;
                    }
                    _ => continue,
                }
                self.changes |= Changes::SESSIONS;
            }
            self.approving.clear();
            self.answering.clear();
            self.decided.clear();
            self.drop_permits(None);
            self.discarding.clear();
            self.log.disconnected();
            self.tasks.output.disconnected();
            if let Some(diff) = &mut self.diff
                && let DiffState::Loading = diff.state
            {
                diff.state = DiffState::Failed(live!(link.dropped));
            }
        }
        self.status = status;
        (self.replaced, self.asks_restart) = (false, false);
        self.changes |= Changes::STATUS | Changes::DIFF | Changes::LOG;
    }

    fn message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Hello { .. } => {}
            ServerMessage::Reply { id: SUBSCRIBE_ID, result } => match result {
                Ok(Reply::State {
                    events,
                    system,
                    runs,
                    projects,
                    worktrees,
                    commands,
                    tasks,
                    security,
                    permission_mode,
                    watched,
                }) => {
                    self.security = security;
                    self.default_mode = permission_mode;
                    self.commands = commands.into_iter().map(clean_commands).collect();
                    self.projects = projects.into_iter().map(clean_project).collect();
                    self.changes |= Changes::PROJECTS;
                    if let View::Project(id) = self.view
                        && self.project(id).is_none()
                    {
                        self.show(View::Home);
                    }
                    self.worktrees = worktrees.into_iter().map(clean_worktree).collect();
                    self.worktrees.sort_by_key(|w| w.id);
                    self.sessions =
                        runs.iter().filter_map(|outline| Session::read(&outline.run)).collect();
                    self.changes |= Changes::SESSIONS;
                    self.unattend(|m, id| m.session(id).is_none_or(|s| !s.status.waiting()));
                    let sessions = &self.sessions;
                    let gone = |id| !sessions.iter().any(|s| s.id == id);
                    let forgot = self.comments.forget(gone);
                    self.commented(forgot);
                    self.can.clear();
                    self.clear_permits();
                    for outline in &runs {
                        self.enable(&outline.run);
                    }
                    self.reopen();
                    let outside = runs.iter().map(|outline| &outline.run);
                    let outside = outside.filter(|run| matches!(run.id(), RunId::External(_)));
                    self.externals_read(outside.cloned().collect());
                    self.watched_read(watched);
                    self.jobs = runs.into_iter().filter_map(Outline::job).map(sanitized).collect();
                    self.tools = None;
                    self.jobs.sort_by_key(|w| w.id);
                    self.events.clear();
                    events.into_iter().for_each(|e| self.push_event(e));
                    self.system = Some(system);
                    self.changes |= Changes::JOBS | Changes::EVENTS;
                    self.changes |= Changes::SYSTEM;
                    self.reconcile();
                    self.tasks_read(tasks);
                }
                Ok(_) => self.fail(live!(link.unexpected_reply)),
                Err(e) => self.fail(e.into()),
            },
            ServerMessage::Reply { id, result } => {
                if let Some(pending) = self.pending.remove(&id) {
                    if let (Pending::OpenSession, Err(e)) = (&pending, &result) {
                        self.unstarted = Some(e.clone());
                    }
                    self.reply(pending, result.map_err(Live::from));
                }
            }
            ServerMessage::Watched { group } => self.put_watched(group),
            ServerMessage::WatchedRemoved { group } => self.watched_gone(group),
            ServerMessage::Run(outline) if matches!(outline.run.id(), RunId::External(_)) => {
                let _ = self.enable(&outline.run);
                let RunId::External(id) = outline.run.id() else { return };
                self.put_external(id, outline.run);
            }
            ServerMessage::RunRemoved { run: RunId::External(id) } => {
                self.can.remove(&RunId::External(id));
                self.external_gone(id);
            }
            ServerMessage::Run(outline) if outline.plan.is_some() => {
                let asks = self.enable(&outline.run);
                let run = asks.then(|| outline.run.clone());
                let Some(job) = outline.job().map(sanitized) else { return };
                self.job_alert(&job);
                self.put_job(job);
                run.iter().for_each(|run| self.alert_permit(run));
                self.reconcile();
            }
            ServerMessage::RunRemoved { run: RunId::Workflow(job) } => {
                self.can.remove(&job.into());
                self.drop_permits(Some(job.into()));
                self.jobs.retain(|w| w.id != job);
                self.changes |= Changes::JOBS;
                self.reconcile();
            }
            ServerMessage::Project { project } => {
                let project = clean_project(project);
                match self.projects.binary_search_by_key(&project.id, |p| p.id) {
                    Ok(ix) => self.projects[ix] = project,
                    Err(ix) => self.projects.insert(ix, project),
                }
                self.changes |= Changes::PROJECTS;
            }
            ServerMessage::SecurityDefault { security } => {
                self.security = security;
                self.changes |= Changes::PROJECTS;
            }
            ServerMessage::PermissionDefault { mode } => {
                self.default_mode = mode;
                self.changes |= Changes::PROJECTS | Changes::SESSIONS;
            }
            ServerMessage::ProjectRemoved { project } => {
                self.projects.retain(|p| p.id != project);
                self.changes |= Changes::PROJECTS;
                if self.view == View::Project(project) {
                    self.show(View::Home);
                }
            }
            ServerMessage::Run(outline) => {
                if self.enable(&outline.run) {
                    self.alert_permit(&outline.run);
                }
                let Some(mut session) = Session::read(&outline.run) else { return };
                if let Some(chosen) = self.chosen_engine(session.id) {
                    session.engine = chosen;
                }
                self.session_alert(&session);
                let worked = |s: &Session| s.status == SessionStatus::Working;
                if !worked(&session) && self.session(session.id).is_some_and(worked) {
                    self.glance_at_usage(session.engine.backend);
                }
                if !session.status.waiting() {
                    self.unattend(|_, id| id == session.id);
                }
                match self.sessions.binary_search_by_key(&session.id, |s| s.id) {
                    Ok(ix) => self.sessions[ix] = session,
                    Err(ix) => self.sessions.insert(ix, session),
                }
                self.changes |= Changes::SESSIONS;
                self.read_session_diff();
            }
            ServerMessage::RunRemoved { run } => {
                self.can.remove(&run);
                self.drop_permits(Some(run));
                let RunId::Session(session) = run else { return };
                let worktree = self.session(session).and_then(|s| self.worktree(s.worktree));
                let project = worktree.and_then(|w| self.project_of(&w.repo));
                self.sessions.retain(|s| s.id != session);
                self.forget_tasks(session);
                self.unattend(|_, id| id == session);
                let forgot = self.comments.forget(|id| id == session);
                self.commented(forgot);
                self.changes |= Changes::SESSIONS;
                if self.view == View::Session(session) {
                    self.show(project.map_or(View::NewSession, View::Project));
                }
            }
            ServerMessage::Worktree { worktree } => {
                let worktree = clean_worktree(worktree);
                let known = self.worktree(worktree.id).map(|w| w.deliveries.len());
                if known.is_some_and(|n| n < worktree.deliveries.len()) {
                    let here = |s: &&Session| s.worktree == worktree.id && s.status.waiting();
                    let done: Vec<_> = self.sessions.iter().filter(here).map(|s| s.id).collect();
                    done.into_iter().for_each(|id| self.attend(id));
                }
                match self.worktrees.binary_search_by_key(&worktree.id, |w| w.id) {
                    Ok(ix) => self.worktrees[ix] = worktree,
                    Err(ix) => self.worktrees.insert(ix, worktree),
                }
                self.changes |= Changes::SESSIONS;
                self.read_session_diff();
            }
            ServerMessage::WorktreeRemoved { worktree } => {
                self.worktrees.retain(|w| w.id != worktree);
                self.changes |= Changes::SESSIONS;
            }
            ServerMessage::Writes { run: RunId::Session(session), step, writes, .. } => {
                self.written(session, step, writes);
            }
            ServerMessage::Writes { run: RunId::Workflow(job), step, attempt, writes } => {
                let here = |t: &&mut Followed| {
                    let ((of, node), now) = &t.source;
                    (*of, node.as_str(), *now) == (job, step.as_str(), attempt)
                };
                let Some(tools) = self.tools.as_mut().filter(here) else { return };
                let Some(talk) = &mut tools.calls else { return };
                self.changes |= Changes::JOBS;
                if writes.into_iter().any(|write| talk.write(write).is_err()) {
                    self.tools = None;
                    self.follow_tools();
                }
            }
            ServerMessage::Writes { run: RunId::External(run), step, attempt, writes } => {
                self.external_writes(run, step, attempt, writes);
            }
            ServerMessage::Queue { run, queue } => {
                if let Some(open) = self.open.as_mut().filter(|open| run == open.id.into()) {
                    open.queue = Some(queue);
                    self.changes |= Changes::TALK;
                }
            }
            ServerMessage::Commands { offered } => {
                let of = (offered.backend, &offered.repo);
                self.commands.retain(|c| (c.backend, &c.repo) != of);
                self.commands.push(clean_commands(offered));
                self.changes |= Changes::SESSIONS;
            }
            ServerMessage::Cloning { dest, stage, percent } => {
                self.clone_progress(&dest, stage, percent);
            }
            ServerMessage::Task { task } => self.put_task(task),
            ServerMessage::Event { event } => {
                self.push_event(event);
                self.changes |= Changes::EVENTS;
            }
            ServerMessage::System { system } => {
                let old = self.system.replace(system).unwrap_or(system);
                if (System { available_mb: system.available_mb, ..old }) != system {
                    self.changes |= Changes::SYSTEM;
                }
            }
        }
    }

    fn written(&mut self, session: SessionId, step: Id, writes: Vec<Write>) {
        let open = self.open.as_mut().filter(|open| open.id == session);
        let Some(talk) = open.and_then(|open| open.talk_mut(&step)) else { return };
        self.changes |= Changes::TALK;
        let lost = writes.into_iter().any(|write| talk.write(write).is_err());
        let asked = |p: &Pending| matches!(p, Pending::Talk { session: s, step: t } if (*s, t) == (session, &step));
        if lost && !self.pending.values().any(asked) {
            self.follow_step(session, step);
        }
    }

    fn follow_step(&mut self, session: SessionId, step: Id) {
        let command = Command::Follow { run: session.into(), step: step.clone() };
        if self.online()
            && let Err(e) = self.request(command, Pending::Talk { session, step })
        {
            self.fail(e);
        }
    }

    fn leave_step(&mut self, session: SessionId, step: Id) {
        if self.online() {
            let _ = self.request(Command::Leave { run: session.into(), step }, Pending::Quiet);
        }
    }

    fn follow_tools(&mut self) {
        let seen = self.selection().filter(|_| self.step_tab().is_some());
        let started = seen.filter(|(_, node)| node.started_at.is_some() && self.online());
        let source = started.map(|(job, node)| ((job.id, node.spec.id.clone()), node.attempt));
        if self.tools.as_ref().map(|tools| &tools.source) == source.as_ref() {
            return;
        }
        if let Some(old) = self.tools.take()
            && self.online()
            && source.as_ref().is_none_or(|(key, _)| *key != old.source.0)
        {
            let (run, step) = (old.source.0.0.into(), (&old.source.0.1).into());
            let _ = self.request(Command::Leave { run, step }, Pending::Quiet);
        }
        let Some(source) = source else { return };
        let command = Command::Follow { run: source.0.0.into(), step: (&source.0.1).into() };
        if self.request(command, Pending::Tools { source: source.clone() }).is_ok() {
            self.tools = Some(Followed { source, calls: None });
        }
    }

    pub fn tools(&self) -> Option<&Transcript> {
        let (job, node) = self.selection()?;
        let tools = self.tools.as_ref()?;
        let here = tools.source.1 == node.attempt
            && (tools.source.0.0, &tools.source.0.1) == (job.id, &node.spec.id);
        tools.calls.as_ref().filter(|_| here).map(Talk::said)
    }

    fn put_job(&mut self, new: Job) {
        match self.jobs.binary_search_by_key(&new.id, |w| w.id) {
            Ok(ix) => {
                let old = &mut self.jobs[ix];
                for (old, new) in old.nodes.iter_mut().zip(&new.nodes) {
                    old.log_lines = new.log_lines;
                }
                if *old == new {
                    return;
                }
                *old = new;
            }
            Err(ix) => self.jobs.insert(ix, new),
        }
        self.changes |= Changes::JOBS;
    }

    fn push_event(&mut self, event: Event) {
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    fn reconcile(&mut self) {
        if let Some(diff) = &mut self.diff {
            let node = self
                .jobs
                .iter()
                .find(|w| w.id == diff.node.0)
                .and_then(|w| w.node(&diff.node.1).ok());
            let current = node.and_then(|n| n.commit.as_ref());
            if current != Some(&diff.commit) && !matches!(diff.state, DiffState::Outdated) {
                diff.state = DiffState::Outdated;
                diff.accept_truncated = false;
                self.changes |= Changes::DIFF;
            }
        }
        let mut approving = std::mem::take(&mut self.approving);
        approving.retain(|(key, commit)| {
            self.node(key).is_some_and(|n| {
                n.status == NodeStatus::Checkpoint && n.commit.as_ref() == Some(commit)
            })
        });
        self.approving = approving;
        let mut answering = std::mem::take(&mut self.answering);
        answering.retain(|key| self.node(key).is_some_and(|n| !n.questions.is_empty()));
        self.answering = answering;

        let mut discarding = std::mem::take(&mut self.discarding);
        discarding.retain(|id| self.job(*id).is_some());
        self.discarding = discarding;
        self.confirming = self.confirming.filter(|(id, loss)| match loss {
            Loss::Stop => self.job(*id).is_some_and(runs),
            Loss::Discard => self.job(*id).is_some() && self.delivery_of(*id).is_none(),
        });

        if self.active.is_some_and(|id| self.job(id).is_none()) {
            self.active = None;
            if self.view == View::Workflow {
                self.show(View::Work);
            }
        }
        let follow = self.follow && self.step_tab() != Some(Tab::Changes);
        let valid = |key: &NodeKey| Some(key.0) == self.active && self.node(key).is_some();
        if follow || !self.selected.as_ref().is_some_and(valid) {
            let current = self.active_job().map(|w| (w.id, current(w).spec.id.clone()));
            if self.selected != current {
                self.selected = current;
                self.changes |= Changes::VIEW;
            }
        }
        self.follow_log();
        self.follow_tools();
    }

    fn follow_log(&mut self) {
        let node = self.selection().map(|(w, n)| ((w.id, n.spec.id.clone()), n));
        let (source, total) = match node {
            Some((key, node)) => (Some((key, node.attempt)), node.log_lines),
            None => (None, 0),
        };
        if self.log.follow(source, total) {
            self.changes |= Changes::LOG;
        }
    }

    fn reply(&mut self, pending: Pending, result: Result<Reply, Live>) {
        match pending {
            Pending::Approve { node } => match result {
                Ok(_) => self.inform(live!(toast.approved)),
                Err(e) => {
                    self.approving.retain(|(key, _)| *key != node);
                    self.changes |= Changes::DIFF;
                    self.fail(live!(toast.not_approved, error = e));
                }
            },
            Pending::Diff { node, commit } => {
                let Some(diff) = &mut self.diff else { return };
                let expected = diff.node == node && diff.commit == commit;
                if !expected || !matches!(diff.state, DiffState::Loading) {
                    return;
                }
                diff.state = match result {
                    Ok(Reply::Diff { commit: compared, .. }) if compared != commit => {
                        DiffState::Outdated
                    }
                    Ok(Reply::Diff { text, truncated, .. }) => DiffState::Ready {
                        text: Rc::new(RefCell::new(DiffText::parse(&text))),
                        truncated,
                    },
                    Ok(_) => DiffState::Failed(live!(link.unexpected_reply)),
                    Err(e) => DiffState::Failed(e),
                };
                self.changes |= Changes::DIFF;
            }
            Pending::Log { source, start } => {
                let lines = match result {
                    Ok(Reply::Log { start, total, lines }) => Ok((start, total, lines)),
                    Ok(_) => Err(live!(link.unexpected_reply)),
                    Err(e) => Err(e),
                };
                if self.log.receive(&source, start, lines) {
                    self.changes |= Changes::LOG;
                }
            }
            Pending::Output(source) => self.output_read(source, result),
            Pending::Answer { node } => match result {
                Ok(_) => self.inform(live!(toast.answered)),
                Err(e) => {
                    self.answering.retain(|key| *key != node);
                    self.changes |= Changes::JOBS;
                    self.fail(live!(toast.not_answered, error = e));
                }
            },
            Pending::Discard { job } => match result {
                Ok(_) => self.inform(live!(toast.discarded)),
                Err(e) => {
                    self.discarding.retain(|id| *id != job);
                    self.changes |= Changes::JOBS;
                    self.fail(live!(toast.not_discarded, error = e));
                }
            },
            Pending::OpenSession => {
                self.starting = match result {
                    Ok(Reply::Created { run: RunId::Session(session) }) => {
                        self.open_session(session);
                        Create::Created
                    }
                    Ok(_) => Create::Failed(live!(link.unexpected_reply)),
                    Err(e) => Create::Failed(e),
                };
                self.changes |= Changes::SESSIONS;
            }
            Pending::CreateProject => {
                self.creating = match result {
                    Ok(Reply::ProjectCreated { project }) => {
                        self.show(View::Project(project));
                        Create::Created
                    }
                    Ok(_) => Create::Failed(live!(link.unexpected_reply)),
                    Err(e) => Create::Failed(e),
                };
                self.changes |= Changes::PROJECTS;
            }
            Pending::CloneProject => self.cloned(result),
            Pending::CancelClone => {}
            Pending::Branches { place } => {
                let Some(shown) = self.branches.as_mut().filter(|b| b.place == place) else {
                    return;
                };
                match result {
                    Ok(Reply::Branches { current, branches }) => {
                        (shown.current, shown.list, shown.note) = (current, branches, None);
                    }
                    Ok(_) => shown.note = Some(live!(link.unexpected_reply)),
                    Err(e) => shown.note = Some(e),
                }
                self.changes |= Changes::SESSIONS;
            }
            Pending::Backends => match result {
                Ok(Reply::Backends { backends }) => {
                    self.backends = Some(backends);
                    self.changes |= Changes::SESSIONS;
                }
                Ok(_) => self.fail(live!(link.unexpected_reply)),
                Err(e) => self.fail(live!(toast.unknown_agents, error = e)),
            },
            Pending::Models { backend } => {
                let offer = match result {
                    Ok(Reply::Models { mut models }) => {
                        for model in &mut models {
                            model.label = clean(&model.label, LINE_CHARS);
                            model.efforts.retain(|effort| valid_effort(effort));
                        }
                        Offer::Ready(models)
                    }
                    Ok(_) => Offer::Failed(live!(link.unexpected_reply)),
                    Err(e) => Offer::Failed(e),
                };
                self.models.insert(backend, offer);
                self.changes |= Changes::SESSIONS;
            }
            Pending::Usage { backend } => {
                let meter = self.usage.entry(backend).or_default();
                meter.reading = false;
                meter.error = None;
                match result {
                    Ok(Reply::Usage { mut read }) => {
                        let line = |text: &mut String| *text = clean(text, LINE_CHARS);
                        read.usage.plan.iter_mut().for_each(line);
                        read.usage.windows.iter_mut().flat_map(|w| &mut w.scope).for_each(line);
                        meter.read = Some(read);
                    }
                    Ok(_) => meter.error = Some(live!(link.unexpected_reply)),
                    Err(e) => meter.error = Some(e),
                }
                self.changes |= Changes::USAGE;
            }
            Pending::Talk { session, step } => {
                let Some(open) = self.open.as_mut().filter(|o| o.id == session) else { return };
                let top = open.inside.last_mut();
                let chat = step == Id::chat();
                if !chat && top.as_ref().is_none_or(|inside| inside.id != step) {
                    return;
                }
                self.changes |= Changes::TALK;
                let (talk, offered) = match result {
                    Ok(Reply::Transcript { transcript, offered, .. }) => {
                        (Talk::from(transcript), offered)
                    }
                    other => {
                        if !chat {
                            open.inside.pop();
                        }
                        return self.fail(match other {
                            Ok(_) => live!(link.unexpected_reply),
                            Err(e) => e,
                        });
                    }
                };
                if let Some(inside) = top.filter(|_| !chat) {
                    (inside.conversation, inside.offered) = (Some(talk), offered);
                    return;
                }
                let said = |unsure: &Unsure| {
                    let new = talk.said().next().saturating_sub(unsure.after) as usize;
                    let sent = reveal(&unsure.message.text);
                    let count = unsure.message.files.all().len();
                    talk.said().entries.iter().rev().take(new).any(|entry| {
                        matches!(&entry.content, Content::Person { text, files }
                            if *text == sent && files.len() == count)
                    }) || open.queue.iter().flat_map(Queue::messages).any(|queued| {
                        queued.id >= unsure.queued
                            && queued.text == unsure.message.text
                            && queued.files.len() == count
                    })
                };
                for unsure in self.unsure.extract_if(.., |u| u.session == session) {
                    if said(&unsure) {
                        self.unsent.retain(|u| *u != (session, unsure.message.clone()));
                        let sent = self.comments.sent(session, &unsure.message.text);
                        if sent {
                            self.changes |= Changes::COMMENTS;
                        }
                        self.arrived.push((session, unsure.message));
                    }
                }
                open.conversation = Some(talk);
            }
            Pending::Tools { source } => {
                let Some(tools) = self.tools.as_mut().filter(|t| t.source == source) else {
                    return;
                };
                match result {
                    Ok(Reply::Transcript { attempt, transcript, .. }) if attempt == source.1 => {
                        tools.calls = Some(transcript.into());
                        self.changes |= Changes::JOBS;
                    }
                    Ok(_) => {}
                    Err(e) => self.fail(e),
                }
            }
            Pending::Say { session, message, .. } => match result {
                Ok(_) => {
                    let sent = self.comments.sent(session, &message.text);
                    self.commented(sent);
                }
                Err(e) => {
                    self.unsent.push((session, message));
                    self.changes |= Changes::TALK;
                    self.fail(live!(toast.not_sent, error = e));
                }
            },
            Pending::EditQueued { session, text } => {
                if let Err(e) = result {
                    self.give_back(session, text);
                    self.fail(live!(queue.not_changed, error = e));
                }
            }
            Pending::SessionDiff { session, commit } => {
                let Some(open) = self.open.as_mut().filter(|o| o.id == session) else { return };
                if open.reading.as_ref() != Some(&commit) {
                    return;
                }
                open.reading = None;
                match result {
                    Ok(Reply::Diff { commit: compared, text, truncated }) => {
                        let text = Rc::new(RefCell::new(DiffText::parse(&text)));
                        open.diff = Some((compared, text, truncated));
                        self.changes |= Changes::TALK;
                        self.follow_comments(session);
                        self.read_session_diff();
                    }
                    Ok(_) => self.fail(live!(link.unexpected_reply)),
                    Err(e) => self.fail(live!(toast.unreadable_changes, error = e)),
                }
            }
            Pending::Engine { session, before } => {
                if let Err(e) = result {
                    if let Some(known) = self.sessions.iter_mut().find(|s| s.id == session) {
                        known.engine = before;
                    }
                    self.changes |= Changes::SESSIONS;
                    self.fail(e);
                }
            }
            Pending::Copy { session, step } => self.copy_told(session, step, result),
            Pending::Quiet => {
                if let Err(e) = result {
                    self.fail(e);
                }
            }
            Pending::Outside { run, step, attempt } => {
                self.external_told((run, step, attempt), result);
            }
            Pending::SayOutside { run, step, text } => {
                if let Err(e) = result {
                    self.unsaid.push((run, step, text));
                    self.changes |= Changes::TALK;
                    self.fail(live!(toast.not_sent, error = e));
                }
            }
            Pending::Decide(decision) => {
                if let Err(e) = result {
                    self.decided.retain(|decided| *decided != decision);
                    self.changes |= Changes::SESSIONS;
                    self.fail(live!(toast.not_sent, error = e));
                }
            }
            Pending::Permit(key) => self.permit_answered(key, result),
            Pending::Action(done) => match result {
                Ok(_) => self.inform(done),
                Err(e) => self.fail(e),
            },
        }
    }

    fn request(&mut self, command: Command, pending: Pending) -> Result<(), Live> {
        let id = self.next_id;
        self.link.send(id, command)?;
        self.next_id += 1;
        self.pending.insert(id, pending);
        Ok(())
    }

    fn action(&mut self, command: Command, done: Live) {
        if let Err(e) = self.request(command, Pending::Action(done)) {
            self.fail(e);
        }
    }

    pub fn inform(&mut self, text: Live) {
        self.notice = Some(Notice { error: false, text });
        self.changes |= Changes::NOTICE;
    }

    pub fn fail(&mut self, text: Live) {
        self.notice = Some(Notice { error: true, text });
        self.changes |= Changes::NOTICE;
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
        self.changes |= Changes::NOTICE;
    }

    pub fn show(&mut self, view: View) {
        if view == View::Workflow && self.active_job().is_none() {
            return;
        }
        self.diff = None;
        self.confirming = None;
        self.leave_session();
        self.leave_files();
        self.view = view;
        self.tab = if view == View::Workflow { Tab::Graph } else { Tab::Talk };
        self.aside = None;
        self.chosen_run = None;
        self.changes |= Changes::VIEW | Changes::DIFF;
        self.follow_tools();
        self.follow_external();
    }

    pub fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.look_at_step();
    }

    pub fn show_aside(&mut self, tab: Option<Tab>) {
        self.follow &= tab.is_none();
        self.aside = tab;
        self.look_at_step();
    }

    fn look_at_step(&mut self) {
        self.changes |= Changes::VIEW | Changes::DIFF;
        self.follow_tools();
        if self.step_tab() == Some(Tab::Changes) {
            self.read_diff();
        }
    }

    fn leave_session(&mut self) {
        if let Some(open) = self.open.take() {
            open.following().for_each(|step| self.leave_step(open.id, step));
        }
    }

    pub fn on(&self, view: View) -> bool {
        !self.viewing && self.view == view
    }

    pub fn view_files(&mut self) {
        if self.is_choosing() {
            self.choice = Choice::Made;
        }
        self.viewing = true;
        self.changes |= Changes::VIEW;
    }

    pub fn choose_project(&mut self) {
        (self.viewing, self.choice) = (true, Choice::Open);
        self.changes |= Changes::VIEW;
    }

    pub fn shows_files(&self) -> bool {
        self.viewing && !self.is_choosing()
    }

    pub fn is_choosing(&self) -> bool {
        self.viewing && self.choice == Choice::Open
    }

    pub fn has_chosen(&self) -> bool {
        self.viewing && self.choice == Choice::Made
    }

    fn leave_files(&mut self) {
        (self.viewing, self.choice) = (false, Choice::None);
    }

    pub fn file_beside(&self) -> Option<SessionId> {
        match self.view {
            View::Session(id) if !self.viewing && self.beside.contains(&id) => Some(id),
            _ => None,
        }
    }

    pub fn open_beside(&mut self) {
        if let View::Session(id) = self.view {
            self.leave_files();
            self.tab = Tab::Talk;
            self.beside.insert(id);
            self.changes |= Changes::VIEW;
        }
    }

    pub fn close_beside(&mut self) {
        if let View::Session(id) = self.view
            && self.beside.remove(&id)
        {
            self.changes |= Changes::VIEW;
        }
    }

    pub fn open_session(&mut self, id: SessionId) {
        if self.viewing && self.view == View::Session(id) {
            self.leave_files();
            self.changes |= Changes::VIEW;
            return;
        }
        self.show(View::Session(id));
        self.open = Some(Open {
            id,
            conversation: None,
            queue: None,
            diff: None,
            inside: vec![],
            reading: None,
        });
        self.changes |= Changes::TALK;
        if let Some(session) = self.session(id) {
            self.glance_at_usage(session.engine.backend);
        }
        self.follow_step(id, Id::chat());
        self.read_session_diff();
    }

    pub fn talk_to(&mut self, id: SessionId) {
        if !self.on(View::Session(id)) {
            self.open_session(id);
        }
        while self.leave_subagent() {}
        self.show_tab(Tab::Talk);
    }

    pub fn open_subagent(&mut self, id: SessionId, subagent: Id) {
        if self.viewing || self.view != View::Session(id) {
            self.open_session(id);
        }
        if let Some(open) = &mut self.open {
            let shown = open.inside.last().is_some_and(|inside| inside.id == subagent);
            if !shown {
                let left = open.inside.last().map(|inside| inside.id.clone());
                open.inside.clear();
                left.into_iter().for_each(|step| self.leave_step(id, step));
                self.go_inside(subagent);
            }
        }
    }

    pub fn go_inside(&mut self, subagent: Id) {
        let Some(open) = &self.open else { return };
        let mut listed = self.session(open.id).into_iter().flat_map(|s| &s.subagents);
        let listed = listed.rfind(|s| s.id == subagent).map(|s| &s.detail[..]);
        let told = open.talk().and_then(|talk| step(talk, &subagent)).map(|(detail, _)| detail);
        let detail = told.or(listed).unwrap_or_default().to_owned();
        let (id, above) = (open.id, open.inside.last().map(|inside| inside.id.clone()));
        above.into_iter().for_each(|step| self.leave_step(id, step));
        let inside = Inside { id: subagent, detail, conversation: None, offered: true };
        self.open.as_mut().expect("está abierta").inside.push(inside);
        self.changes |= Changes::TALK | Changes::VIEW;
        self.watch_subagent();
    }

    pub fn leave_subagent(&mut self) -> bool {
        let Some(open) = &mut self.open else { return false };
        let id = open.id;
        let Some(left) = open.inside.pop() else { return false };
        self.changes |= Changes::TALK | Changes::VIEW;
        self.leave_step(id, left.id);
        self.watch_subagent();
        true
    }

    fn watch_subagent(&mut self) {
        let Some(open) = &self.open else { return };
        let Some(inside) = open.inside.last() else { return };
        self.follow_step(open.id, inside.id.clone());
    }

    fn reopen(&mut self) {
        if let View::Session(id) = self.view {
            match self.session(id) {
                Some(_) => {
                    let viewing = (std::mem::take(&mut self.viewing), self.choice);
                    let open = self.open.as_mut();
                    let inside = open.map(|open| std::mem::take(&mut open.inside));
                    self.open_session(id);
                    if let Some(open) = &mut self.open {
                        open.inside = inside.unwrap_or_default();
                    }
                    self.watch_subagent();
                    (self.viewing, self.choice) = viewing;
                }
                None => self.show(View::NewSession),
            }
        }
    }

    fn read_session_diff(&mut self) {
        let Some((session, open)) = self.open_one() else { return };
        let (id, worktree) = (session.id, session.worktree);
        let commit = self.worktree(worktree).and_then(|w| w.commit().map(str::to_owned));
        let shown = open.diff.as_ref().map(|(commit, ..)| commit);
        if shown == commit.as_ref() || open.reading.is_some() {
            return;
        }
        let Some(commit) = commit else {
            self.open.as_mut().expect("está abierta").diff = None;
            if self.tab == Tab::Changes {
                self.show_tab(Tab::Talk);
            }
            self.changes |= Changes::TALK;
            self.follow_comments(id);
            return;
        };
        let pending = Pending::SessionDiff { session: id, commit: commit.clone() };
        if self.request(Command::ReadWorktreeDiff { worktree }, pending).is_ok() {
            self.open.as_mut().expect("está abierta").reading = Some(commit);
        }
    }

    pub fn read_backends(&mut self) {
        if self.online()
            && let Err(e) = self.request(Command::Backends, Pending::Backends)
        {
            self.fail(e);
        }
    }

    pub fn read_models(&mut self, backend: Backend) {
        let asked = |p: &Pending| matches!(p, Pending::Models { backend: b } if *b == backend);
        if !self.online() || self.pending.values().any(asked) {
            return;
        }
        let offer = match self.request(Command::Models { backend }, Pending::Models { backend }) {
            Ok(_) if matches!(self.models.get(&backend), Some(Offer::Ready(_))) => return,
            Ok(_) => Offer::Reading,
            Err(e) => Offer::Failed(e),
        };
        self.models.insert(backend, offer);
        self.changes |= Changes::SESSIONS;
    }

    fn read_usage(&mut self, backend: Backend, fresh_ms: u64) {
        let meter = self.usage.entry(backend).or_default();
        let age = meter.read.as_ref().map(|read| now_ms().saturating_sub(read.at));
        if meter.reading || age.is_some_and(|age| age < fresh_ms) || !self.online() {
            return;
        }
        let sent = self.request(Command::Usage { backend }, Pending::Usage { backend });
        let meter = self.usage.entry(backend).or_default();
        meter.tried_at = now_ms();
        meter.reading = sent.is_ok();
        meter.error = sent.err();
        self.changes |= Changes::USAGE;
    }

    fn glance_at_usage(&mut self, backend: Backend) {
        let tried = self.usage.get(&backend).map_or(0, |meter| meter.tried_at);
        if agent(backend).limits == Limits::Glanced
            && self.problem(backend).is_none()
            && now_ms().saturating_sub(tried) >= USAGE_GLANCE_MS
        {
            self.read_usage(backend, USAGE_GLANCE_MS);
        }
    }

    pub fn look_at_usage(&mut self) {
        self.read_backends();
        for backend in self.ready_backends() {
            let slow = agent(backend).limits == Limits::Slow;
            self.read_usage(backend, if slow { USAGE_GLANCE_MS } else { USAGE_LOOK_MS });
        }
    }

    pub fn refresh_usage(&mut self) {
        self.read_backends();
        self.ready_backends().into_iter().for_each(|backend| self.read_usage(backend, 0));
    }

    pub fn forget_usage(&mut self, backend: Backend) {
        self.usage.remove(&backend);
        self.changes |= Changes::USAGE;
    }

    pub fn remember_usage(&mut self, reads: HashMap<Backend, UsageRead>) {
        for (backend, read) in reads {
            self.usage.entry(backend).or_default().read.get_or_insert(read);
        }
    }

    pub fn usage_reads(&self) -> HashMap<Backend, UsageRead> {
        let read = |(backend, meter): (&Backend, &Meter)| Some((*backend, meter.read.clone()?));
        self.usage.iter().filter_map(read).collect()
    }

    pub fn ready_backends(&self) -> Vec<Backend> {
        let known = self.backends.iter().flatten();
        known.filter(|b| b.session_problem.is_none()).map(|b| b.backend).collect()
    }

    pub fn read_branches(&mut self, place: Place) {
        if !self.online() {
            return;
        }
        if self.branches.as_ref().is_none_or(|b| b.place != place) {
            let note = Some(live!(toast.reading_branches));
            self.branches =
                Some(Branches { place: place.clone(), current: None, list: vec![], note });
        }
        let command = Command::Branches { place: place.clone() };
        if let Err(e) = self.request(command, Pending::Branches { place }) {
            self.fail(e);
        }
        self.changes |= Changes::SESSIONS;
    }

    pub fn create_project(&mut self, name: String, repo: PathBuf) {
        if self.creating == Create::Sending {
            return;
        }
        let command = Command::CreateProject { name, repo };
        self.creating = match self.request(command, Pending::CreateProject) {
            Ok(()) => Create::Sending,
            Err(e) => Create::Failed(e),
        };
        self.changes |= Changes::PROJECTS;
    }

    pub fn update_project(&mut self, project: ProjectId, name: String, defaults: ProjectDefaults) {
        self.action(Command::UpdateProject { project, name, defaults }, live!(toast.project_saved));
    }

    pub fn secure_new(&mut self, project: Option<ProjectId>, security: Option<SecurityDefault>) {
        let command = match project.map(|id| self.project(id)) {
            None => Command::SetSecurityDefault { security: security.unwrap_or_default() },
            Some(None) => return,
            Some(Some(Project { id, name, defaults, .. })) => Command::UpdateProject {
                project: *id,
                name: name.clone(),
                defaults: ProjectDefaults { security, ..defaults.clone() },
            },
        };
        self.action(command, live!(security.default_saved));
    }

    pub fn remove_project(&mut self, project: ProjectId) {
        let done = match self.sessions_of(Some(project)).next() {
            Some(_) => live!(toast.project_removed_keeping_sessions),
            None => live!(toast.project_removed),
        };
        self.action(Command::RemoveProject { project }, done);
    }

    pub fn start_session(
        &mut self,
        place: Place,
        base: Option<String>,
        new_worktree: bool,
        engine: Engine,
        mode: Option<PermissionMode>,
        message: Message,
    ) {
        if self.starting == Create::Sending {
            return;
        }
        self.unstarted = None;
        let (files, text) = (message.files.paths(), message.text);
        let command = Command::Open { place, base, new_worktree, engine, text, files, mode };
        self.starting = match self.request(command, Pending::OpenSession) {
            Ok(()) => Create::Sending,
            Err(e) => Create::Failed(e),
        };
        self.changes |= Changes::SESSIONS;
    }

    pub fn say(&mut self, session: SessionId, message: Message) -> bool {
        let (text, files) = (message.text.clone(), message.files.paths());
        let order = Order::Say { step: Id::chat(), text, files };
        let command = Command::Order { run: session.into(), order };
        let known = self.open.as_ref().filter(|o| o.id == session);
        let queued = known.and_then(|o| o.queue.as_ref()).map_or(0, Queue::next);
        let after = known.and_then(|o| o.conversation.as_ref());
        let after = after.map_or(0, |talk| talk.said().next());
        let sent = self.request(command, Pending::Say { session, message, after, queued });
        let Err(e) = sent else { return true };
        self.fail(live!(toast.not_sent, error = e));
        false
    }

    pub fn change_queue(&mut self, session: SessionId, change: QueueChange) -> bool {
        let pending = match &change {
            QueueChange::Edit { text, .. } => Pending::EditQueued { session, text: text.clone() },
            QueueChange::Remove { .. } | QueueChange::Resume => Pending::Quiet,
        };
        let sent = self.request(Command::Queue { run: session.into(), change }, pending);
        let Err(e) = sent else { return true };
        self.fail(e);
        false
    }

    pub fn give_back(&mut self, session: SessionId, text: String) {
        self.unsent.push((session, Message { text, files: Default::default() }));
        self.changes |= Changes::TALK;
    }

    pub fn set_engine(&mut self, session: SessionId, engine: Engine) {
        let Some(at) = self.sessions.iter().position(|s| s.id == session) else { return };
        let before = self.sessions[at].engine.clone();
        if engine == before {
            return;
        }
        let command =
            Command::SetEngine { run: session.into(), step: Id::chat(), engine: engine.clone() };
        match self.request(command, Pending::Engine { session, before }) {
            Ok(()) => self.sessions[at].choose(engine),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::SESSIONS;
    }

    fn chosen_engine(&self, session: SessionId) -> Option<Engine> {
        let waiting =
            |p: &Pending| matches!(p, Pending::Engine { session: s, .. } if *s == session);
        let known = self.session(session)?;
        self.pending.values().any(waiting).then(|| known.engine.clone())
    }

    pub fn rename_session(&mut self, session: SessionId, title: String) -> bool {
        let sent = self.request(Command::Rename { run: session.into(), title }, Pending::Quiet);
        let Err(e) = sent else { return true };
        self.fail(e);
        false
    }

    pub fn interrupt(&mut self, session: SessionId) {
        let order = Order::Interrupt { step: Id::chat() };
        let command = Command::Order { run: session.into(), order };
        if let Err(e) = self.request(command, Pending::Quiet) {
            self.fail(e);
        }
    }

    pub fn deliver(&mut self, kind: DeliveryKind) {
        let Some((session, open)) = self.open_one() else { return };
        let Some((commit, _, false)) = &open.diff else { return };
        let Some(worktree) = self.worktree(session.worktree) else { return };
        if worktree.clone().deliver(commit).is_err() {
            return;
        }
        let command = Command::Deliver { worktree: worktree.id, commit: commit.clone(), kind };
        let done = match kind {
            DeliveryKind::Merge => live!(toast.merged),
            DeliveryKind::PullRequest => live!(toast.pull_request_open),
        };
        self.action(command, done);
    }

    pub fn archive_session(&mut self, session: SessionId, archived: bool) {
        let done =
            if archived { live!(toast.session_archived) } else { live!(toast.session_restored) };
        self.action(Command::Archive { run: session.into(), archived }, done);
    }

    pub fn delete_session(&mut self, session: SessionId) {
        self.action(Command::Delete { run: session.into() }, live!(toast.conversation_deleted));
    }

    pub fn retire_worktree(&mut self, worktree: WorktreeId) {
        let keeps = self.worktree(worktree).is_some_and(Worktree::keeps_work);
        let done = match keeps {
            true => live!(toast.retired_keeping_branch),
            false => live!(toast.retired),
        };
        self.action(Command::RetireWorktree { worktree }, done);
    }

    pub fn discard_worktree(&mut self, worktree: WorktreeId) {
        self.action(Command::DiscardWorktree { worktree }, live!(toast.changes_discarded));
    }

    pub fn open_job(&mut self, id: JobId) {
        let Some(node) = self.job(id).map(|w| current(w).spec.id.clone()) else { return };
        self.active = Some(id);
        self.show(View::Workflow);
        self.select((id, node));
        self.follow = true;
    }

    pub fn open_step(&mut self, key: NodeKey, tab: Tab) {
        if self.node(&key).is_none() {
            return;
        }
        if self.run() != Some(key.0.into()) || self.viewing {
            self.open_job(key.0);
        }
        self.select(key);
        match self.tab() {
            Tab::Graph => self.show_aside(Some(tab)),
            _ => self.show_tab(tab),
        }
    }

    pub fn next_need(&mut self) {
        let Some(job) = self.active_job() else { return };
        let asks: Vec<_> = job.attentions().into_iter().map(|a| (a.node, a.kind)).collect();
        let here = self.selected.as_ref().filter(|_| self.step_tab().is_some());
        let at = here.and_then(|(_, node)| asks.iter().position(|(asks, _)| asks == node));
        let Some((node, kind)) = asks.get(at.map_or(0, |at| (at + 1) % asks.len())) else { return };
        let tab = if *kind == AttentionKind::Review { Tab::Changes } else { Tab::Talk };
        self.open_step((job.id, node.clone()), tab);
    }

    pub fn back(&mut self) {
        if self.viewing {
            match self.choice {
                Choice::Made => self.choice = Choice::Open,
                Choice::None | Choice::Open => self.leave_files(),
            }
            self.changes |= Changes::VIEW;
            return;
        }
        if self.expanded() {
            return self.show_tab(Tab::Talk);
        }
        if self.leave_subagent() {
            return;
        }
        match self.view {
            View::Welcome
            | View::Home
            | View::Work
            | View::Session(_)
            | View::External(_)
            | View::NewSession
            | View::Project(_)
            | View::Settings => {}
            View::Watched(_) => self.choose_watched(None),
            View::NewProject => self.show(View::Home),
            View::Stardome => self.show(View::Settings),
            View::Workflow if self.tab() != Tab::Graph => self.show_tab(Tab::Graph),
            View::Workflow if self.aside.is_some() => self.show_aside(None),
            View::Workflow => self.show(View::Work),
        }
    }

    pub fn hold(&mut self) {
        self.follow = false;
    }

    pub fn select(&mut self, key: NodeKey) {
        self.follow = false;
        if self.selected.as_ref() == Some(&key) {
            return;
        }
        self.active = Some(key.0);
        self.selected = Some(key);
        self.changes |= Changes::VIEW;
        self.follow_log();
        self.follow_tools();
        match self.step_tab() {
            Some(Tab::Changes) => self.read_diff(),
            _ => self.diff = None,
        }
    }

    pub fn read_diff(&mut self) {
        self.changes |= Changes::DIFF;
        let Some((key, commit)) = self
            .selection()
            .and_then(|(w, n)| Some(((w.id, n.spec.id.clone()), n.commit.clone()?)))
        else {
            self.diff = None;
            return;
        };
        let current = self.diff.as_ref().is_some_and(|d| {
            d.node == key
                && d.commit == commit
                && matches!(d.state, DiffState::Loading | DiffState::Ready { .. })
        });
        if current {
            return;
        }
        let command = Command::ReadDiff { run: key.0.into(), step: (&key.1).into() };
        let pending = Pending::Diff { node: key.clone(), commit: commit.clone() };
        let state = match self.request(command, pending) {
            Ok(()) => DiffState::Loading,
            Err(e) => DiffState::Failed(e),
        };
        self.diff = Some(Diff { node: key, commit, state, accept_truncated: false });
    }

    pub fn accept_truncated(&mut self, accept: bool) {
        if let Some(diff) = &mut self.diff {
            diff.accept_truncated = accept;
            self.changes |= Changes::DIFF;
        }
    }

    pub fn approval(&self, key: &NodeKey) -> Approval {
        let Some(node) = self.node(key).filter(|_| self.can(key.0).approve) else {
            return Approval::None;
        };
        if node.status != NodeStatus::Checkpoint {
            return Approval::None;
        }
        if self.approving.iter().any(|(sent, _)| sent == key) {
            return Approval::Sent;
        }
        match &self.diff {
            _ if !self.online() => Approval::Offline,
            Some(Diff {
                node: shown,
                commit,
                state: DiffState::Ready { truncated, .. },
                accept_truncated,
            }) if shown == key && node.commit.as_ref() == Some(commit) => {
                if *truncated && !accept_truncated {
                    Approval::NeedsAccept
                } else {
                    Approval::Ready { node: key.clone(), commit: commit.clone() }
                }
            }
            _ => Approval::NeedsDiff,
        }
    }

    pub fn approve(&mut self, key: &NodeKey) {
        let Approval::Ready { node, commit } = self.approval(key) else { return };
        let approved = Some(commit.clone());
        let command =
            self.decision(&node, |step, need| Order::Approve { step, need, commit: approved });
        match self.request(command, Pending::Approve { node: node.clone() }) {
            Ok(()) => self.approving.push((node, commit)),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::DIFF;
    }

    fn decision(&self, key: &NodeKey, order: impl FnOnce(Id, Id) -> Order) -> Command {
        let need = self.node(key).map_or_else(|| 0.into(), Node::need_id);
        Command::Order { run: key.0.into(), order: order((&key.1).into(), need) }
    }

    pub fn reject(&mut self, key: NodeKey, reason: String) {
        let command = self.decision(&key, |step, need| Order::Reject { step, need, reason });
        self.action(command, live!(toast.rejected));
    }

    pub fn retry(&mut self, (job, node): NodeKey) {
        let order = Order::Retry { step: (&node).into() };
        self.action(Command::Order { run: job.into(), order }, live!(toast.requeued));
    }

    pub fn secure(&mut self, job: JobId, attempts: Option<u8>) {
        let done = match attempts {
            Some(_) => live!(security.added),
            None => live!(security.removed),
        };
        self.action(Command::Secure { run: job.into(), attempts }, done);
    }

    pub fn cancel(&mut self, job: JobId) {
        let command = Command::Order { run: job.into(), order: Order::Cancel };
        self.action(command, live!(toast.job_stopped));
    }

    pub fn resume(&mut self, job: JobId) {
        let Some(wf) = self.job(job) else { return };
        let nodes = wf.nodes.iter().filter(|n| stopped(n)).map(|n| n.spec.id.clone());
        for node in nodes.collect::<Vec<_>>() {
            self.retry((job, node));
        }
    }

    pub fn ask(&mut self, job: JobId, loss: Loss) {
        self.confirming = Some((job, loss));
        if self.notice.as_ref().is_some_and(|n| !n.error) {
            self.dismiss_notice();
        }
        self.changes |= Changes::JOBS;
    }

    pub fn keep(&mut self) {
        self.confirming = None;
        self.changes |= Changes::JOBS;
    }

    pub fn discard(&mut self, job: JobId) {
        if self.discarding(job) {
            return;
        }
        match self.request(Command::Delete { run: job.into() }, Pending::Discard { job }) {
            Ok(()) => self.discarding.push(job),
            Err(e) => self.fail(e),
        }
        self.keep();
    }

    pub fn directive(&mut self, (job, node): NodeKey, text: String) {
        let done = live!(toast.directive_saved);
        self.action(Command::Instruct { run: job.into(), step: (&node).into(), text }, done);
    }

    pub fn answer(&mut self, key: NodeKey, text: String) {
        if self.answering(&key) {
            return;
        }
        let command = self.decision(&key, |step, need| Order::Answer { step, need, text });
        match self.request(command, Pending::Answer { node: key.clone() }) {
            Ok(()) => self.answering.push(key),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::JOBS;
    }

    pub fn restart_stops_agents(&self) -> bool {
        self.status == Status::Outdated || self.online() && self.agents_working() > 0
    }

    pub fn ask_restart(&mut self) {
        match self.restart_stops_agents() {
            true => self.asks_restart = true,
            false => self.restart_service(),
        }
        self.changes |= Changes::STATUS;
    }

    pub fn keep_service(&mut self) {
        self.asks_restart = false;
        self.changes |= Changes::STATUS;
    }

    pub fn dismiss_replaced(&mut self) {
        (self.replaced, self.asks_restart) = (false, false);
        self.changes |= Changes::STATUS;
    }

    pub fn restart_service(&mut self) {
        self.asks_restart = false;
        match self.status {
            Status::Online => {
                if let Err(e) = self.request(Command::Shutdown, Pending::Quiet) {
                    self.fail(e);
                }
            }
            _ => self.link.restart(),
        }
    }

    pub fn read_log(&mut self, visible: Range<u64>) {
        if !self.online() {
            return;
        }
        let Some(source) = self.log.source().cloned() else { return };
        for (start, count) in self.log.want(visible) {
            let ((job, node), _) = source.clone();
            let (run, step) = (job.into(), (&node).into());
            let command = Command::ReadLog { run, step, start, count };
            let pending = Pending::Log { source: source.clone(), start };
            if let Err(e) = self.request(command, pending) {
                self.log.receive(&source, start, Err(e));
            }
        }
    }

    pub fn tick(&mut self) {
        self.changes |= Changes::CLOCK;
    }
}

pub fn step_tabs(node: &Node) -> Vec<Tab> {
    let gate = node.spec.kind == NodeKind::Gate;
    let asks = node.status == NodeStatus::Checkpoint;
    let changed = node.commit.is_some() && (gate || asks || node.diff.files > 0);
    let active = !gate || node.log_lines > 0;
    let all = [(true, Tab::Talk), (active, Tab::Activity), (changed, Tab::Changes)];
    all.into_iter().filter(|(has, _)| *has).map(|(_, tab)| tab).collect()
}

pub fn runs(job: &Job) -> bool {
    job.nodes.iter().any(|n| n.status == NodeStatus::Running)
}

pub fn current(job: &Job) -> &Node {
    let nodes = &job.nodes;
    let first = |s| nodes.iter().find(|n| n.status == s);
    job.attention()
        .and_then(|a| nodes.iter().find(|n| n.spec.id == a.node))
        .or_else(|| first(NodeStatus::Running))
        .or_else(|| first(NodeStatus::Queued))
        .unwrap_or(&nodes[nodes.len() - 1])
}

pub fn rejected(node: &Node) -> bool {
    let decided = node.spec.kind == NodeKind::Gate || node.spec.kind.is_security();
    decided && node.status == NodeStatus::Failed && node.commit.is_some()
}

pub fn stopped(node: &Node) -> bool {
    node.status == NodeStatus::Failed
        && node.questions.is_empty()
        && !rejected(node)
        && node.error.as_ref().is_some_and(Failure::is_stop)
}

pub fn ended_at(job: &Job) -> u64 {
    job.nodes.iter().filter_map(|n| n.ended_at).max().unwrap_or(job.created_at)
}

pub fn github_url(url: &str) -> bool {
    url.strip_prefix("https://github.com/")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_graphic()))
}

fn clean_project(mut project: Project) -> Project {
    project.name = clean(&project.name, NAME_CHARS);
    project
}

fn clean_commands(mut offered: AgentCommands) -> AgentCommands {
    for command in &mut offered.commands {
        command.name = clean(&command.name, NAME_CHARS);
        command.description.iter_mut().for_each(|d| *d = clean(d, LINE_CHARS));
    }
    offered
}

fn clean_worktree(mut worktree: Worktree) -> Worktree {
    for branch in [&mut worktree.branch, &mut worktree.base_branch] {
        *branch = clean(branch, NAME_CHARS);
    }
    for delivery in &mut worktree.deliveries {
        delivery.result = clean(&delivery.result, LINE_CHARS);
        delivery.by.iter_mut().for_each(|by| *by = clean(by, NAME_CHARS));
    }
    worktree
}

fn sanitized(mut job: Job) -> Job {
    let line = |s: &mut String, max| *s = clean(s, max);
    let block = |s: &mut String| *s = clean_block(s, BLOCK_CHARS);
    line(&mut job.spec.name, NAME_CHARS);
    line(&mut job.spec.base_branch, NAME_CHARS);
    job.spec.repo = clean(&job.spec.repo.to_string_lossy(), LINE_CHARS).into();
    for edge in &mut job.spec.edges {
        line(&mut edge.label, 40);
    }
    for node in &mut job.nodes {
        line(&mut node.spec.name, NAME_CHARS);
        match &mut node.spec.kind {
            NodeKind::Agent { prompt, engine: Engine { model, .. }, .. } => {
                block(prompt);
                model.iter_mut().for_each(|m| line(m, NAME_CHARS));
            }
            NodeKind::Command { run, fix } => {
                block(run);
                if let Some(FixLoop { engine: Engine { model: Some(model), .. }, .. }) = fix {
                    line(model, NAME_CHARS);
                }
            }
            NodeKind::Security { fix, check } => {
                check.iter_mut().for_each(block);
                fix.engine.model.iter_mut().for_each(|m| line(m, NAME_CHARS));
            }
            NodeKind::Gate => {}
        }
        for one in node.verdict.iter_mut().flat_map(|verdict| &mut verdict.findings) {
            one.name.iter_mut().for_each(|name| line(name, NAME_CHARS));
            one.path = clean(&one.path.to_string(), LINE_CHARS).into();
            one.text = clean(&one.text.replace('\n', " "), LINE_CHARS);
        }
        for step in node.steps.iter_mut().chain(&mut node.kept) {
            clean_call(&mut step.call);
        }
        block(&mut node.summary);
        node.questions.iter_mut().for_each(block);
        node.directives.iter_mut().for_each(block);
        node.commit.take_if(|c| c.len() > 64 || !c.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    job
}

#[cfg(test)]
pub mod tests {
    use std::sync::mpsc::Receiver;

    use stardust_core::{
        AttentionKind, Billing, DiffStat, Engines, EventKind, JobSpec, Notice, Origin, Problem,
        Usage, Workflow, protocol::Request,
    };

    use stardust_core::{ToolCall, ToolKind};

    use super::*;
    use crate::talk::Subagent;

    pub const REPO: &str = if cfg!(windows) { "C:/r" } else { "/r" };

    const SYSTEM: System =
        System { running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 };

    fn gate() -> NodeKey {
        (JobId(1), "approval".try_into().unwrap())
    }

    fn job(repo: &str) -> JobSpec {
        JobSpec {
            name: "Demo".into(),
            repo: repo.into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: DeliveryKind::Merge,
            permission_mode: None,
            workflow: Workflow::standard("", "true", &Engines::default()),
        }
    }

    pub(super) fn at_gate(commit: &str) -> Job {
        let mut wf = Job::new(JobId(1), job(REPO), 0).unwrap();
        for id in wf.nodes.iter().map(|n| n.spec.id.clone()).collect::<Vec<_>>() {
            let attempt = wf.start(&id, 1).unwrap();
            wf.finish(&id, attempt, commit.into(), DiffStat::default(), String::new(), 2).unwrap();
        }
        wf
    }

    pub(super) fn model(job: Job) -> (Model, Receiver<Vec<u8>>) {
        let (link, rx) = Link::for_test();
        let mut model = Model::new(link);
        model.receive(Incoming::Status(Status::Online));
        reply(
            &mut model,
            SUBSCRIBE_ID,
            Ok(Reply::State {
                events: vec![],
                system: SYSTEM,
                runs: vec![(&job).into()],
                projects: vec![],
                worktrees: vec![],
                commands: vec![],
                tasks: vec![],
                security: Default::default(),
                permission_mode: Default::default(),
                watched: vec![],
            }),
        );
        model.open_job(JobId(1));
        (model, rx)
    }

    pub(super) fn reply(model: &mut Model, id: u64, result: Result<Reply, Failure>) {
        model.receive(Incoming::Message(ServerMessage::Reply { id, result }));
    }

    fn update(model: &mut Model, job: Job) {
        model.receive(Incoming::Message(ServerMessage::Run((&job).into())));
    }

    pub(super) fn sent(rx: &Receiver<Vec<u8>>) -> Vec<Request> {
        rx.try_iter().map(|l| serde_json::from_slice(&l).unwrap()).collect()
    }

    fn look(model: &mut Model, rx: &Receiver<Vec<u8>>) -> u64 {
        model.open_step(gate(), Tab::Changes);
        let asked = sent(rx).into_iter().find(|r| matches!(r.command, Command::ReadDiff { .. }));
        asked.expect("se piden los cambios").id
    }

    fn review(model: &mut Model, rx: &Receiver<Vec<u8>>, truncated: bool) {
        let id = look(model, rx);
        let commit = model.diff.as_ref().unwrap().commit.clone();
        reply(model, id, Ok(Reply::Diff { commit, text: "+x".into(), truncated }));
    }

    #[test]
    fn approval_needs_the_diff_and_sends_the_commit_shown() {
        let (mut model, rx) = model(at_gate("aaa1"));
        assert_eq!(model.selected, Some(gate()), "se abre por lo que espera a la persona");
        assert_eq!(model.approval(&gate()), Approval::NeedsDiff);
        model.approve(&gate());
        assert!(sent(&rx).is_empty());

        review(&mut model, &rx, false);
        assert_eq!(
            model.approval(&gate()),
            Approval::Ready { node: gate(), commit: "aaa1".into() }
        );
        model.approve(&gate());
        model.approve(&gate());
        let [request] = &sent(&rx)[..] else { panic!("debe salir una sola aprobación") };
        assert!(matches!(&request.command, Command::Order {
            order: Order::Approve { commit: Some(commit), .. }, ..
        } if commit == "aaa1"));
        assert_eq!(model.approval(&gate()), Approval::Sent);

        reply(&mut model, request.id, Ok(Reply::Done));
        assert_eq!(model.approval(&gate()), Approval::Sent, "bloqueado hasta ver el nuevo estado");
        let mut merged = at_gate("aaa1");
        merged.approve(&gate().1, 3).unwrap();
        update(&mut model, merged);
        assert_eq!(model.approval(&gate()), Approval::None);
    }

    #[test]
    fn the_phase_by_default_is_asked_for_everyone_or_for_a_project() {
        use SecurityDefault::{Off, UpTo};
        let (mut model, rx) = model(at_gate("a"));
        let defaults = ProjectDefaults { check: "true".into(), ..ProjectDefaults::default() };
        let (id, name, repo) = (ProjectId(4), "Pagos".into(), REPO.into());
        let project = Project { id, name, repo, created_at: 0, defaults: defaults.clone() };
        model.receive(Incoming::Message(ServerMessage::Project { project }));
        sent(&rx);
        assert_eq!(model.security, Off, "viene apagada");
        model.secure_new(None, Some(UpTo(2)));
        model.secure_new(Some(id), Some(Off));
        model.secure_new(Some(id), None);
        model.secure_new(Some(ProjectId(9)), Some(Off));
        let asked: Vec<_> = sent(&rx).into_iter().map(|request| request.command).collect();
        let [Command::SetSecurityDefault { security }, one, back] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert_eq!(*security, UpTo(2));
        for (command, security) in [(one, Some(Off)), (back, None)] {
            let Command::UpdateProject { project, name, defaults: told } = command else {
                panic!("{command:?}")
            };
            let expected = ProjectDefaults { security, ..defaults.clone() };
            assert_eq!((project, name.as_str(), told), (&id, "Pagos", &expected));
        }
        let told = ServerMessage::SecurityDefault { security: UpTo(2) };
        model.receive(Incoming::Message(told));
        assert_eq!(model.security, UpTo(2));
    }

    #[test]
    fn a_security_phase_that_stops_is_decided_like_an_approval() {
        let mut wf = at_gate("aaa1");
        wf.secure(Some(1)).unwrap();
        let key: NodeKey = (wf.id, wf.security().unwrap().spec.id.clone());
        let attempt = wf.start(&key.1, 3).unwrap();
        let trouble = Some(Problem::NoStardome.into());
        let finding = stardust_core::Warning {
            level: stardust_core::Level::High,
            blocks: true,
            name: Some("A\u{202e}".into()),
            path: "src/a.rs".into(),
            line: Some(3),
            text: "x\ny".into(),
        };
        let verdict = stardust_core::Verdict { trouble, findings: vec![finding], more: 0 };
        wf.review(&key.1, attempt, verdict).unwrap();
        wf.finish(&key.1, attempt, "bbb2".into(), DiffStat::default(), String::new(), 4).unwrap();
        let (mut model, rx) = model(wf);
        assert_eq!(model.selected, Some(key.clone()), "se abre por lo que espera a la persona");
        let told = &model.node(&key).unwrap().verdict.as_ref().unwrap().findings[0];
        assert_eq!((told.name.as_deref(), told.text.as_str()), (Some("A‹U+202E›"), "x y"));
        assert_eq!(model.approval(&key), Approval::NeedsDiff);
        model.open_step(key.clone(), Tab::Changes);
        let asked = sent(&rx).pop().expect("se piden los cambios").id;
        let commit = "bbb2".to_owned();
        reply(&mut model, asked, Ok(Reply::Diff { commit, text: "+x".into(), truncated: false }));
        model.approve(&key);
        model.secure(key.0, Some(3));
        let [approved, limit] = &sent(&rx)[..] else { panic!("dos órdenes") };
        assert!(matches!(&approved.command, Command::Order {
            order: Order::Approve { commit: Some(commit), .. }, ..
        } if commit == "bbb2"));
        assert!(matches!(limit.command, Command::Secure { attempts: Some(3), .. }));
    }

    #[test]
    fn a_phase_opens_its_files_in_the_folder_it_worked_in() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        assert_eq!(model.phase_folder(), None);
        let mut last = worktree(8, REPO, Some("aaa1"));
        (last.job, last.path) = (Some(JobId(1)), "/d/wf-1/ultima".into());
        model.receive(Incoming::Message(ServerMessage::Worktree { worktree: last }));
        let (job, node) = model.selection().unwrap();
        let folder = job.folder_of(&node.spec.id).as_str();
        assert_eq!(model.phase_folder(), Some(PathBuf::from("/d/wf-1").join(folder)));
    }

    #[test]
    fn the_changes_of_a_session_expand_and_go_back() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.receive(Incoming::Message(ServerMessage::Run(session().run().into())));
        let id = SessionId(3);
        model.open_session(id);
        model.show_tab(Tab::Changes);
        assert!(!model.expanded() && model.tab() == Tab::Talk, "sin cambios no hay nada que ver");

        let text = Rc::new(RefCell::new(DiffText::parse("")));
        model.open.as_mut().unwrap().diff = Some(("aaa".into(), text, false));
        model.show_tab(Tab::Changes);
        assert!(model.expanded() && !model.tabs().contains(&Tab::Changes));
        model.back();
        assert_eq!((model.expanded(), model.view), (false, View::Session(id)));

        model.show_tab(Tab::Changes);
        model.open_beside();
        assert_eq!((model.expanded(), model.file_beside()), (false, Some(id)), "se ve el fichero");
        model.show_tab(Tab::Changes);
        model.view_files();
        assert!(!model.expanded());
        model.back();
        assert!(model.expanded());
        model.read_session_diff();
        assert_eq!((model.compared(), model.tab()), (false, Tab::Talk), "ya no hay cambios");
    }

    #[test]
    fn files_go_back_to_the_list_only_if_it_was_shown() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.show(View::Home);
        model.choose_project();
        assert!(model.is_choosing() && !model.on(View::Home));
        model.view_files();
        assert!(model.viewing && !model.is_choosing());
        model.back();
        assert!(model.is_choosing());
        model.back();
        assert!(model.on(View::Home));
        model.view_files();
        model.back();
        assert!(model.on(View::Home));
        model.choose_project();
        model.view_files();
        model.show(View::Work);
        model.view_files();
        model.back();
        assert!(model.on(View::Work));
    }

    #[test]
    fn each_session_remembers_its_file_beside() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.open_beside();
        assert_eq!(model.file_beside(), None);
        model.view = View::Session(SessionId(1));
        model.open_beside();
        assert_eq!(model.file_beside(), Some(SessionId(1)));
        model.view = View::Session(SessionId(2));
        assert_eq!(model.file_beside(), None);
        model.view = View::Session(SessionId(1));
        model.view_files();
        assert_eq!(model.file_beside(), None);
        model.back();
        assert_eq!(model.file_beside(), Some(SessionId(1)));
        model.close_beside();
        assert_eq!((model.file_beside(), model.view), (None, View::Session(SessionId(1))));
    }

    #[test]
    fn a_new_commit_invalidates_the_review() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, false);
        update(&mut model, at_gate("bbb2"));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Outdated));
        assert_eq!(model.approval(&gate()), Approval::NeedsDiff);
        model.approve(&gate());
        assert!(sent(&rx).is_empty());

        update(&mut model, at_gate("aaa1"));
        assert_eq!(model.approval(&gate()), Approval::NeedsDiff);
        review(&mut model, &rx, false);
        assert!(matches!(model.approval(&gate()), Approval::Ready { .. }));
    }

    #[test]
    fn a_late_diff_does_not_count_for_the_new_commit() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let old = look(&mut model, &rx);
        update(&mut model, at_gate("bbb2"));
        model.open_step(gate(), Tab::Changes);
        let diff =
            |text: &str| Reply::Diff { commit: "aaa1".into(), text: text.into(), truncated: false };
        reply(&mut model, old, Ok(diff("+viejo")));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Loading));
        assert_eq!(model.approval(&gate()), Approval::NeedsDiff);
    }

    #[test]
    fn a_diff_of_another_commit_cannot_be_approved() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let id = look(&mut model, &rx);
        let diff = Reply::Diff { commit: "bbb2".into(), text: "+x".into(), truncated: false };
        reply(&mut model, id, Ok(diff));
        assert!(matches!(model.diff.as_ref().unwrap().state, DiffState::Outdated));
        assert_eq!(model.approval(&gate()), Approval::NeedsDiff);
    }

    #[test]
    fn a_truncated_diff_needs_explicit_acceptance() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, true);
        assert_eq!(model.approval(&gate()), Approval::NeedsAccept);
        model.approve(&gate());
        assert!(sent(&rx).is_empty());
        model.accept_truncated(true);
        assert!(matches!(model.approval(&gate()), Approval::Ready { .. }));
        update(&mut model, at_gate("bbb2"));
        assert!(!model.diff.as_ref().unwrap().accept_truncated);
    }

    #[test]
    fn a_failed_approval_can_be_repeated() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, false);
        model.approve(&gate());
        reply(&mut model, sent(&rx)[0].id, Err(Failure::other("checkout con cambios")));
        assert!(model.notice.as_ref().unwrap().error);
        assert!(matches!(model.approval(&gate()), Approval::Ready { .. }));

        model.approve(&gate());
        model.receive(Incoming::Status(Status::Offline("x".into())));
        assert_eq!(model.approval(&gate()), Approval::Offline);
    }

    #[test]
    fn a_replaced_service_restarts_only_after_asking_when_agents_work() {
        let (mut model, rx) = model(at_gate("aaa1"));
        sent(&rx);
        let pid = std::process::id();
        model.receive(Incoming::Replaced(pid));
        assert!(!model.replaced, "es de una conexión anterior");
        model.link.serve(pid);
        model.receive(Incoming::Replaced(pid));
        assert!(model.replaced);

        let busy = System { running_nodes: 1, ..SYSTEM };
        model.receive(Incoming::Message(ServerMessage::System { system: busy }));
        model.ask_restart();
        assert!(model.asks_restart && sent(&rx).is_empty());
        model.keep_service();
        assert!(!model.asks_restart && model.replaced);
        model.ask_restart();
        model.restart_service();
        assert!(matches!(sent(&rx)[..], [Request { command: Command::Shutdown, .. }]));

        model.receive(Incoming::Message(ServerMessage::System { system: SYSTEM }));
        model.ask_restart();
        assert!(!model.asks_restart);
        assert!(matches!(sent(&rx)[..], [Request { command: Command::Shutdown, .. }]));
        model.receive(Incoming::Status(Status::Offline("x".into())));
        assert!(!model.replaced);

        model.receive(Incoming::Status(Status::Outdated));
        model.ask_restart();
        assert!(model.asks_restart, "no se sabe si hay agentes trabajando");
    }

    #[test]
    fn log_growth_only_repaints_the_log() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.take_changes();
        update(&mut model, at_gate("aaa1"));
        assert!(model.take_changes().is_empty(), "sin cambios no se repinta");
        let mut wf = at_gate("aaa1");
        wf.nodes.last_mut().unwrap().log_lines = 5;
        update(&mut model, wf);
        assert_eq!(model.take_changes(), Changes::LOG);
        model.read_log(0..5);
        assert!(matches!(sent(&rx)[0].command, Command::ReadLog { start: 0, count: 5, .. }));
    }

    #[test]
    fn free_memory_repaints_nothing() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let system = |system, model: &mut Model| {
            model.take_changes();
            model.receive(Incoming::Message(ServerMessage::System { system }));
            model.take_changes()
        };
        assert!(system(System { available_mb: 2000, ..SYSTEM }, &mut model).is_empty());
        assert_eq!(system(System { running_nodes: 1, ..SYSTEM }, &mut model), Changes::SYSTEM);
    }

    #[test]
    fn hostile_text_is_neutralized_on_arrival() {
        let mut wf = at_gate("no-es-hash");
        wf.spec.name = "\u{1b}[31mDemo\u{202e}".into();
        wf.nodes[0].summary = format!("a\u{7}\n{}", "x".repeat(99_999));
        let (mut model, _rx) = model(wf);
        let wf = &model.jobs[0];
        assert_eq!(wf.spec.name, "Demo‹U+202E›");
        assert!(wf.nodes[0].summary.starts_with("a‹U+0007›\nx"));
        assert!(wf.nodes[0].summary.chars().count() < BLOCK_CHARS + 50);
        assert_eq!(wf.nodes.last().unwrap().commit, None);
        model.open_step(gate(), Tab::Changes);
        assert!(model.diff.is_none(), "sin commit fiable no hay diff que aprobar");
    }

    #[test]
    fn events_are_bounded() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        for seq in 0..MAX_EVENTS as u64 + 10 {
            let event = Event {
                seq,
                at: 0,
                about: Subject::System,
                kind: EventKind::System,
                notice: Notice::Finished,
            };
            model.receive(Incoming::Message(ServerMessage::Event { event }));
        }
        assert_eq!((model.events.len(), model.events[0].seq), (MAX_EVENTS, 10));
    }

    fn failed(error: impl Into<Failure>) -> Job {
        let mut wf = Job::new(JobId(1), job(REPO), 0).unwrap();
        let id = wf.nodes[0].spec.id.clone();
        let attempt = wf.start(&id, 1).unwrap();
        wf.fail(&id, attempt, error.into(), 2).unwrap();
        wf
    }

    #[test]
    fn a_discard_is_confirmed_sent_once_and_leaves_the_job() {
        let id = JobId(1);
        let (mut model, rx) = model(failed(Failure::other("código 1")));
        model.ask(id, Loss::Discard);
        assert!(sent(&rx).is_empty(), "preguntar no descarta");
        model.keep();
        assert_eq!(model.confirming, None);

        model.ask(id, Loss::Discard);
        model.discard(id);
        model.discard(id);
        let [request] = &sent(&rx)[..] else { panic!("debe salir un solo descarte") };
        assert!(matches!(request.command, Command::Delete { run } if run == id.into()));
        assert_eq!(model.confirming, None);

        reply(&mut model, request.id, Err(Failure::other("ocupado")));
        assert!(model.job(id).is_some() && !model.discarding(id));
        model.discard(id);
        assert_eq!(sent(&rx).len(), 1);

        model.receive(Incoming::Message(ServerMessage::RunRemoved { run: id.into() }));
        assert!(model.jobs.is_empty() && !model.discarding(id));
        assert_eq!((model.view, model.active, &model.selected), (View::Work, None, &None));
    }

    #[test]
    fn discarding_another_job_does_not_move_the_view() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let other = Job::new(JobId(2), job(REPO), 0).unwrap();
        update(&mut model, other);
        model.receive(Incoming::Message(ServerMessage::RunRemoved { run: JobId(2).into() }));
        assert_eq!((model.view, &model.selected), (View::Workflow, &Some(gate())));
    }

    #[test]
    fn a_stopped_job_is_not_a_failure() {
        let is_stopped = |error: Failure| stopped(&failed(error).nodes[0]);
        assert!(is_stopped(Problem::Stopped.into()) && is_stopped(Problem::Cancelled.into()));
        assert!(!is_stopped(Failure::other("cancelado")), "un fallo no se disfraza de parada");
        let mut refused = at_gate("aaa1");
        refused.reject(&gate().1, "cancelado".into(), 3).unwrap();
        let node = refused.node(&gate().1).unwrap();
        assert!(rejected(node) && !stopped(node), "un rechazo es un rechazo, diga lo que diga");

        let (mut model, rx) = model(failed(Problem::Stopped));
        model.resume(JobId(1));
        let [request] = &sent(&rx)[..] else { panic!("se repite solo la fase detenida") };
        assert!(matches!(request.command, Command::Order { order: Order::Retry { .. }, .. }));
    }

    fn asking() -> Job {
        let mut wf = Job::new(JobId(1), job(REPO), 0).unwrap();
        let id = wf.nodes[0].spec.id.clone();
        let attempt = wf.start(&id, 1).unwrap();
        wf.ask(&id, attempt, vec!["¿A o\u{202e} B?".into()], 2).unwrap();
        wf
    }

    #[test]
    fn answers_are_sent_once_and_can_be_repeated_if_rejected() {
        let (mut model, rx) = model(asking());
        let key = model.selected.clone().unwrap();
        assert_eq!(model.node(&key).unwrap().questions, ["¿A o‹U+202E› B?"]);
        model.answer(key.clone(), "A".into());
        model.answer(key.clone(), "A".into());
        let [request] = &sent(&rx)[..] else { panic!("debe salir una sola respuesta") };
        assert!(
            matches!(&request.command, Command::Order { order: Order::Answer { text, .. }, .. } if text == "A")
        );
        assert!(model.answering(&key));
        reply(&mut model, request.id, Err(Failure::other("entrega en curso")));
        assert!(!model.answering(&key) && model.notice.as_ref().unwrap().error);

        model.answer(key.clone(), "A".into());
        let mut wf = asking();
        wf.retry(&key.1).unwrap();
        update(&mut model, wf);
        assert!(!model.answering(&key), "ya no hay nada que contestar");
    }

    #[test]
    fn groups_put_first_what_needs_a_person() {
        let with_id = |mut wf: Job, id| {
            wf.id = JobId(id);
            wf
        };
        let mut done = at_gate("aaa1");
        done.approve(&gate().1, 3).unwrap();
        let fresh = Job::new(JobId(4), job(REPO), 0).unwrap();
        let (mut model, _rx) = model(at_gate("aaa1"));
        for wf in [with_id(done, 2), with_id(asking(), 3), fresh] {
            update(&mut model, wf);
        }
        let groups = model.groups();
        let needs: Vec<_> = groups.needs.iter().map(|(w, a)| (w.id.0, a.kind)).collect();
        assert_eq!(needs, [(3, AttentionKind::Decide), (1, AttentionKind::Review)]);
        assert_eq!((groups.running[0].id.0, groups.done[0].id.0), (4, 2));
    }

    #[test]
    fn selection_follows_the_current_phase_until_someone_chooses() {
        let mut wf = Job::new(JobId(1), job(REPO), 0).unwrap();
        let ids: Vec<_> = wf.nodes.iter().map(|n| n.spec.id.clone()).collect();
        let (mut model, _rx) = model(wf.clone());
        let mut advance = |model: &mut Model, id: &NodeId| {
            let attempt = wf.start(id, 1).unwrap();
            let diff = DiffStat::default();
            wf.finish(id, attempt, "aaa1".into(), diff, String::new(), 2).unwrap();
            update(model, wf.clone());
            model.selected.clone().unwrap().1
        };
        assert_eq!(advance(&mut model, &ids[0]), ids[1]);
        model.select((JobId(1), ids[0].clone()));
        assert_eq!(advance(&mut model, &ids[1]), ids[0]);
    }

    #[test]
    fn back_goes_up_one_level_at_a_time() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.open_step(gate(), Tab::Talk);
        model.show_tab(Tab::Changes);
        let mut views = vec![];
        for _ in 0..4 {
            views.push((model.view, model.tab(), model.aside()));
            model.back();
        }
        let graph = |aside| (View::Workflow, Tab::Graph, aside);
        let whole = (View::Workflow, Tab::Changes, None);
        let work = (View::Work, Tab::Talk, None);
        assert_eq!(views, [whole, graph(Some(Tab::Talk)), graph(None), work]);
    }

    #[test]
    fn each_project_keeps_the_last_commands_its_agent_offered() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let offer = |model: &mut Model, backend, repo: &str, names: &str| {
            let command = |name: &str| AgentCommand { name: name.into(), description: None };
            let commands = names.split(' ').map(command).collect();
            let offered = AgentCommands { backend, repo: repo.into(), commands };
            model.take_changes();
            model.receive(Incoming::Message(ServerMessage::Commands { offered }));
            assert!(model.take_changes().intersects(Changes::SESSIONS));
        };
        let names = |model: &Model, backend, repo: &str| {
            let all = model.commands(backend, Path::new(repo)).into_iter();
            all.map(|c| c.name.clone()).collect::<Vec<_>>()
        };
        offer(&mut model, Backend::Claude, "/a", "/viejo");
        offer(&mut model, Backend::Claude, "/a", "/init /de-a");
        offer(&mut model, Backend::Antigravity, "/a", "/c\u{202e}");
        assert_eq!(names(&model, Backend::Claude, "/a"), ["/init", "/de-a"]);
        assert!(names(&model, Backend::Claude, "/nuevo").is_empty());
        assert!(names(&model, Backend::Codex, "/a").is_empty());
        let odd = &names(&model, Backend::Antigravity, "/a")[0];
        assert!(odd.starts_with("/c") && !odd.contains('\u{202e}'));

        offer(&mut model, Backend::Claude, "/b", "/de-b /init");
        assert_eq!(names(&model, Backend::Claude, "/b"), ["/de-b", "/init"]);
        assert_eq!(names(&model, Backend::Claude, "/nuevo"), ["/init"]);
    }

    #[test]
    fn each_agent_is_asked_for_its_limits_at_its_own_pace() {
        let asked = |minutes: Option<u64>, look: fn(&mut Model)| {
            let (mut model, rx) = model(at_gate("aaa1"));
            let ready = |backend| BackendInfo {
                backend,
                problem: None,
                session_problem: None,
                modes: vec![],
                shared_session: false,
            };
            model.backends = Some(Backend::ALL.map(ready).into());
            if let Some(minutes) = minutes {
                let usage =
                    Usage { plan: None, billing: Billing::Unknown, windows: vec![], note: None };
                let read = UsageRead { at: now_ms() - minutes * 60_000, usage };
                model.remember_usage(Backend::ALL.map(|b| (b, read.clone())).into());
            }
            sent(&rx);
            look(&mut model);
            let backends = sent(&rx).into_iter().filter_map(|request| match request.command {
                Command::Usage { backend } => Some(backend),
                _ => None,
            });
            backends.collect::<Vec<_>>()
        };
        let glance = |model: &mut Model| {
            Backend::ALL.into_iter().for_each(|backend| model.glance_at_usage(backend));
        };
        let cheap = [Backend::Claude, Backend::Codex];
        assert_eq!(asked(None, glance), cheap);
        assert_eq!(asked(Some(2), glance), []);
        assert_eq!(asked(Some(6), glance), cheap);
        let look = Model::look_at_usage;
        assert_eq!(asked(None, look), Backend::ALL);
        assert_eq!(asked(Some(0), look), []);
        assert_eq!(asked(Some(2), look), [Backend::Claude, Backend::Codex, Backend::Opencode]);
        assert_eq!(asked(Some(6), look), Backend::ALL);
    }

    #[test]
    fn only_the_signed_in_agents_show_their_usage() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        assert_eq!(model.ready_backends(), [], "todavía no se sabe");
        let state = |backend, session_problem: Option<Failure>| BackendInfo {
            backend,
            problem: session_problem.clone(),
            session_problem,
            modes: vec![],
            shared_session: false,
        };
        let out = |tool| Some(Problem::SessionExpired { tool }.into());
        model.backends = Some(vec![
            state(Backend::Claude, None),
            state(Backend::Codex, out(Backend::Codex)),
            state(Backend::Opencode, Some(Problem::CheckTimedOut.into())),
        ]);
        assert_eq!(model.ready_backends(), [Backend::Claude]);
    }

    #[test]
    fn a_job_the_daemon_forgets_returns_home() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let state = Reply::State {
            events: vec![],
            system: SYSTEM,
            runs: vec![],
            projects: vec![],
            worktrees: vec![],
            commands: vec![],
            tasks: vec![],
            security: Default::default(),
            permission_mode: Default::default(),
            watched: vec![],
        };
        reply(&mut model, SUBSCRIBE_ID, Ok(state));
        assert_eq!((model.view, &model.selected), (View::Work, &None));
    }

    pub fn session() -> Session {
        Session {
            id: SessionId(3),
            title: "Resta".into(),
            worktree: WorktreeId(8),
            engine: Engine::default(),
            status: SessionStatus::Done,
            archived: false,
            model: None,
            created_at: 0,
            subagents: vec![],
            turn: crate::talk::Turn { number: 1, started_at: 0 },
        }
    }

    pub fn worktree(id: u32, repo: &str, commit: Option<&str>) -> Worktree {
        let origin = Origin {
            repo: repo.into(),
            path: "/w".into(),
            branch: "stardust/wt-8".into(),
            base_branch: "main".into(),
            base: "c0".into(),
        };
        let mut worktree = Worktree::new(WorktreeId(id), origin, 0);
        worktree.enter(SessionId(3)).unwrap();
        worktree.created();
        worktree.leave(SessionId(3));
        let diff = DiffStat { files: commit.is_some() as u32, ..DiffStat::default() };
        worktree.saved(Some((commit.unwrap_or("c0").into(), diff)));
        worktree
    }

    pub(super) fn own(id: &str) -> Id {
        id.try_into().unwrap()
    }

    fn transcript(entries: Vec<Content>) -> Reply {
        let mut transcript = Transcript::default();
        for entry in entries {
            transcript.write(transcript.adding(entry)).unwrap();
        }
        Reply::Transcript { attempt: 1, transcript, offered: true }
    }

    #[test]
    fn a_session_shows_its_talk_and_delivers_only_what_was_seen() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, m| model.receive(Incoming::Message(m));
        let sent = || {
            let requests = rx.try_iter().map(|l| serde_json::from_slice(&l).unwrap());
            requests.collect::<Vec<Request>>()
        };
        send(&mut model, ServerMessage::Run(session().run().into()));
        model.open_session(SessionId(3));
        let asked = sent();
        assert!(matches!(asked.last().unwrap().command, Command::Follow { .. }));
        let update = |text: &str| ServerMessage::Writes {
            run: SessionId(3).into(),
            step: Id::chat(),
            attempt: 1,
            writes: Transcript::default().saying(text),
        };
        send(&mut model, update("perdido"));
        let id = asked.last().unwrap().id;
        reply(&mut model, id, Ok(transcript(vec![])));
        send(&mut model, update("ho\u{202e}la"));
        let talk = model.open.as_ref().unwrap().talk().unwrap();
        assert_eq!(talk.entries[0].content, Content::Agent { text: "ho‹U+202E›la".into() });
        let far = Write::TurnStarted { turn: 7, at: 0 };
        for _ in 0..2 {
            let (run, step) = (SessionId(3).into(), Id::chat());
            let lost = ServerMessage::Writes { run, step, attempt: 1, writes: vec![far.clone()] };
            send(&mut model, lost);
        }
        let again = sent();
        assert!(matches!(again[..], [Request { command: Command::Follow { .. }, .. }]));
        reply(&mut model, again[0].id, Ok(transcript(vec![])));

        send(&mut model, ServerMessage::Worktree { worktree: worktree(8, REPO, Some("c1")) });
        let asked = sent();
        assert!(matches!(asked[0].command, Command::ReadWorktreeDiff { .. }));
        model.deliver(DeliveryKind::Merge);
        assert!(sent().is_empty(), "aún no se han visto los cambios");
        let diff = |commit: &str| Reply::Diff {
            commit: commit.into(),
            text: "+a".into(),
            truncated: false,
        };
        reply(&mut model, asked[0].id, Ok(diff("c1")));
        send(&mut model, ServerMessage::Worktree { worktree: worktree(8, REPO, Some("c2")) });
        let asked = sent();
        model.deliver(DeliveryKind::Merge);
        assert!(sent().is_empty(), "lo visto ya no es lo que hay");
        reply(&mut model, asked[0].id, Ok(diff("c2")));
        model.deliver(DeliveryKind::Merge);
        assert!(matches!(&sent()[0].command, Command::Deliver { commit, .. } if commit == "c2"));

        send(&mut model, ServerMessage::RunRemoved { run: SessionId(3).into() });
        assert_eq!(model.view, View::NewSession);
    }

    #[test]
    fn the_tools_of_a_phase_are_read_apart_and_only_while_it_is_seen() {
        let mut job = at_gate("aaa1");
        let first = job.nodes[0].spec.id.clone();
        job.reject(&gate().1, "no".into(), 3).unwrap();
        job.retry(&first).unwrap();
        let attempt = job.start(&first, 4).unwrap();
        let call = || ToolCall { tool: "Read\t".into(), ..ToolCall::default() };
        let begin =
            |job: &mut Job| job.running_mut(&first, attempt).unwrap().begin("a".into(), call());
        begin(&mut job);
        let (mut model, _rx) = model(job.clone());
        let asked = |model: &Model| {
            let asked =
                |(id, p): (&u64, &Pending)| matches!(p, Pending::Tools { .. }).then_some(*id);
            model.pending.iter().find_map(asked)
        };
        assert_eq!(asked(&model), None, "nadie la mira");
        model.open_step((job.id, first.clone()), Tab::Activity);
        assert!(model.tools().is_none());
        let id = asked(&model).unwrap();
        let transcript = job.nodes[0].transcript();
        reply(&mut model, id, Ok(Reply::Transcript { attempt, transcript, offered: true }));

        let run = RunId::from(job.id);
        let writes = vec![begin(&mut job)];
        let send = |model: &mut Model, message| model.receive(Incoming::Message(message));
        let late = |attempt| ServerMessage::Writes {
            run,
            step: (&first).into(),
            attempt,
            writes: writes.clone(),
        };
        send(&mut model, late(attempt - 1));
        assert_eq!(model.tools().unwrap().entries.len(), 1, "lo de otro intento no cuenta");
        send(&mut model, late(attempt));
        let tools = model.tools().unwrap();
        let clean = |e: &stardust_core::run::Entry| matches!(&e.content, Content::Tool(call) if call.tool == "Read    ");
        assert!(tools.entries.len() == 2 && tools.entries.iter().all(clean));

        job.fail(&first, attempt, Failure::other("x"), 5).unwrap();
        job.retry(&first).unwrap();
        job.start(&first, 6).unwrap();
        send(&mut model, ServerMessage::Run((&job).into()));
        assert!(model.tools().is_none() && asked(&model).is_some(), "otro intento, otra lista");
        model.show(View::Work);
        assert!(model.tools.is_none());
    }

    #[test]
    fn a_subagent_is_followed_only_while_it_is_seen() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, m| model.receive(Incoming::Message(m));
        let id = SessionId(3);
        let listed = Subagent { id: own("a"), detail: "revisa".into() };
        let working = Session { subagents: vec![listed], ..session() };
        send(&mut model, ServerMessage::Run(working.run().into()));
        let news = |subagent: &str, tool: &str| {
            let (kind, detail) = (ToolKind::Subagent, "nieta".into());
            let call = ToolCall { kind, tool: "Agent".into(), detail, ..ToolCall::default() };
            let writes = vec![Transcript::default().calling(tool, call)];
            ServerMessage::Writes { run: id.into(), step: own(subagent), attempt: 1, writes }
        };
        let answer = |model: &mut Model| {
            let asked = |p: &Pending| matches!(p, Pending::Talk { step, .. } if *step == own("a"));
            let asked = *model.pending.iter().find(|(_, p)| asked(p)).unwrap().0;
            reply(model, asked, Ok(transcript(vec![])));
        };
        let inside = |model: &Model| -> Vec<String> {
            let open = model.open.as_ref().unwrap();
            open.inside.iter().map(|i| format!("{} {}", i.id, i.detail)).collect()
        };
        let watched = |request: &Request| match &request.command {
            Command::Follow { step, .. } if *step != Id::chat() => Some(step.to_string()),
            Command::Leave { step, .. } if *step != Id::chat() => Some(format!("-{step}")),
            _ => None,
        };
        let asked = || sent(&rx).iter().filter_map(watched).collect::<Vec<_>>();

        model.open_subagent(id, own("a"));
        model.open_subagent(id, own("a"));
        assert_eq!((asked(), inside(&model)), (vec!["a".into()], vec!["a revisa".to_owned()]));
        answer(&mut model);
        send(&mut model, news("otro", "x"));
        send(&mut model, news("a", "b"));
        assert_eq!(model.open.as_ref().unwrap().talk().unwrap().entries.len(), 1);

        model.go_inside(own("b"));
        assert_eq!(inside(&model), ["a revisa", "b nieta"]);
        assert_eq!(model.open.as_ref().unwrap().ended(), None);
        model.receive(Incoming::Status(Status::Offline("corte".into())));
        model.receive(Incoming::Status(Status::Online));
        model.reopen();
        assert_eq!((asked(), inside(&model).len()), (["-a", "b", "b"].map(String::from).into(), 2));
        model.back();
        model.back();
        assert_eq!(
            (asked(), inside(&model).len()),
            (["-b", "a", "-a"].map(String::from).into(), 0)
        );
        assert!(model.on(View::Session(id)));

        model.open_subagent(id, own("a"));
        model.show(View::Home);
        assert_eq!(asked(), ["a", "-a"]);
        model.open_subagent(id, own("a"));
        model.open_step(gate(), Tab::Changes);
        assert_eq!(asked(), ["a", "-a", "approval"], "ver un workflow también lo deja");
    }

    #[test]
    fn each_run_opens_where_it_should_and_only_offers_what_it_has() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        model.open_job(model.jobs[0].id);
        assert_eq!((model.tab(), model.aside()), (Tab::Graph, None));
        assert_eq!(model.tabs(), [Tab::Talk, Tab::Graph, Tab::Activity, Tab::Changes]);
        model.open_step(gate(), Tab::Activity);
        assert_eq!(model.aside(), Some(Tab::Talk), "una aprobación no tiene actividad");
        assert_eq!(step_tabs(model.node(&gate()).unwrap()), [Tab::Talk, Tab::Changes]);

        model.receive(Incoming::Message(ServerMessage::Run(session().run().into())));
        model.open_session(SessionId(3));
        assert_eq!((model.tab(), model.tabs()), (Tab::Talk, vec![Tab::Talk]));
        model.show_tab(Tab::Changes);
        assert_eq!(model.tab(), Tab::Talk, "sin cambios no se queda en una pestaña que no está");
    }

    #[test]
    fn several_petitions_wait_at_once_and_each_one_warns() {
        let mut wf = at_gate("aaa1");
        let (mut model, _rx) = model(wf.clone());
        model.alerts.clear();
        for ix in [0, 1] {
            wf.nodes[ix].status = NodeStatus::Failed;
            wf.nodes[ix].questions = vec!["¿Cuál?".into()];
            update(&mut model, wf.clone());
            assert_eq!(model.alerts.len(), ix + 1);
        }
        assert_eq!((model.groups().needs.len(), model.pending()), (3, 3));
        model.open_job(wf.id);
        let mut seen = vec![];
        for _ in 0..4 {
            model.next_need();
            seen.push((model.selected.clone().unwrap().1.to_string(), model.aside()));
        }
        assert_eq!(seen[0], seen[3]);
        assert_eq!(seen.iter().filter(|s| s.1 == Some(Tab::Changes)).count(), 1);
        assert_eq!(seen[..3].iter().collect::<std::collections::HashSet<_>>().len(), 3);
    }

    #[test]
    fn what_a_run_cannot_do_is_not_offered() {
        let (mut model, rx) = model(at_gate("aaa1"));
        review(&mut model, &rx, false);
        assert!(model.can(gate().0).approve);
        model.can.clear();
        assert_eq!(model.approval(&gate()), Approval::None);
        model.approve(&gate());
        assert!(sent(&rx).is_empty());
    }

    #[test]
    fn looking_at_files_keeps_the_talk_as_it_was() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.receive(Incoming::Message(ServerMessage::Run(session().run().into())));
        model.open_session(SessionId(3));
        let id = sent(&rx).last().unwrap().id;
        reply(&mut model, id, Ok(transcript(vec![])));
        let talking = |model: &Model| model.open.as_ref().is_some_and(|o| o.conversation.is_some());

        for back in [Model::back, |m: &mut Model| m.open_session(SessionId(3))] {
            model.view_files();
            assert!(!model.on(View::Session(SessionId(3))) && talking(&model));
            back(&mut model);
            assert!(model.on(View::Session(SessionId(3))) && talking(&model));
        }
        assert!(sent(&rx).is_empty(), "no se vuelve a pedir");
        model.view_files();
        model.show(View::Home);
        assert!(model.on(View::Home));
    }

    #[test]
    fn a_session_belongs_to_a_project_or_stands_alone() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, m| model.receive(Incoming::Message(m));
        let id = ProjectId(7);
        let project = Project {
            id,
            name: "Pa\u{202e}gos".into(),
            repo: REPO.into(),
            created_at: 0,
            defaults: Default::default(),
        };
        rx.try_iter().for_each(drop);
        model.show(View::NewProject);
        model.create_project("Pagos".into(), REPO.into());
        let asked = sent(&rx);
        send(&mut model, ServerMessage::Project { project });
        reply(&mut model, asked[0].id, Ok(Reply::ProjectCreated { project: id }));
        assert_eq!((model.view, &model.creating), (View::Project(id), &Create::Created));
        assert_eq!(model.project(id).unwrap().name, "Pa‹U+202E›gos");

        for worktree in [worktree(8, REPO, None), worktree(9, "/otro", None)] {
            send(&mut model, ServerMessage::Worktree { worktree });
        }
        let alone = Session { id: SessionId(4), worktree: WorktreeId(9), ..session() };
        let old = Session { id: SessionId(5), archived: true, ..session() };
        for session in [session(), alone, old] {
            send(&mut model, ServerMessage::Run(session.run().into()));
        }
        assert_eq!(model.archived_of(Some(id)).map(|s| s.id.0).collect::<Vec<_>>(), [5]);
        let ids = |project| model.sessions_of(project).map(|s| s.id.0).collect::<Vec<_>>();
        assert_eq!((ids(Some(id)), ids(None)), (vec![3], vec![4]));
        model.open_session(SessionId(3));
        send(&mut model, ServerMessage::RunRemoved { run: SessionId(3).into() });
        assert_eq!(model.view, View::Project(id), "al borrarla se vuelve a su proyecto");
        send(&mut model, ServerMessage::ProjectRemoved { project: id });
        assert_eq!(model.view, View::Home);
    }

    #[test]
    fn a_session_is_pending_until_it_is_answered_delivered_or_set_aside() {
        let (mut model, _rx) = model(failed(Problem::Stopped));
        let status = |model: &mut Model, status| {
            let session = Session { status, ..session() };
            model.receive(Incoming::Message(ServerMessage::Run(session.run().into())));
        };
        let pending = |model: &Model| model.pending_sessions().count();
        let id = SessionId(3);
        status(&mut model, SessionStatus::Done);
        assert!(model.alerts.is_empty(), "lo que ya estaba no avisa");
        assert_eq!((pending(&model), model.pending()), (1, 2));

        model.take_changes();
        model.attend(id);
        assert!(model.take_changes().intersects(Changes::ATTENDED));
        assert_eq!(pending(&model), 0);
        status(&mut model, SessionStatus::Working);
        assert!(model.attended.is_empty() && pending(&model) == 0);
        status(&mut model, SessionStatus::Failed);
        assert_eq!(pending(&model), 1);
        let [alert] = &model.alerts[..] else { panic!("un solo aviso") };
        assert_eq!((alert.target, alert.reason), (Target::Session(id), Reason::Failed));

        status(&mut model, SessionStatus::Working);
        status(&mut model, SessionStatus::Stopped);
        assert_eq!(model.alerts.len(), 1, "si lo detienes tú, no te avisa");
    }

    #[test]
    fn a_job_alerts_once_when_it_starts_needing_a_person() {
        let (mut model, _rx) = model(Job::new(JobId(1), job(REPO), 0).unwrap());
        update(&mut model, asking());
        update(&mut model, asking());
        let reasons = |model: &Model| model.alerts.iter().map(|a| a.reason).collect::<Vec<_>>();
        assert_eq!(reasons(&model), [Reason::Decide]);
        update(&mut model, failed(Problem::Stopped));
        assert_eq!(model.alerts.len(), 1, "detenerlo no avisa");
    }

    #[test]
    fn a_message_cut_by_the_connection_is_kept_until_it_is_known_to_have_arrived() {
        for arrives in [false, true] {
            let (mut model, _rx) = model(at_gate("aaa1"));
            model.receive(Incoming::Message(ServerMessage::Run(session().run().into())));
            let id = SessionId(3);
            let person = |text: &str| Content::Person { text: text.into(), files: vec![] };
            let read = |model: &mut Model, entries: Vec<Content>| {
                let ask = |p: &Pending| matches!(p, Pending::Talk { .. });
                let asked = model.pending.iter().find(|(_, p)| ask(p)).unwrap();
                let result = Ok(transcript(entries));
                let reply = ServerMessage::Reply { id: *asked.0, result };
                model.receive(Incoming::Message(reply));
            };
            model.open_session(id);
            read(&mut model, vec![person("sigue")]);
            let message = Message { text: "sigue".into(), files: Default::default() };
            assert!(model.say(id, message.clone()));
            model.receive(Incoming::Status(Status::Offline("corte".into())));
            assert_eq!(model.unsent, [(id, message)]);
            assert!(model.notice.as_ref().unwrap().error);

            model.receive(Incoming::Status(Status::Online));
            model.open_session(id);
            let after = if arrives { vec![person("sigue"); 2] } else { vec![person("sigue")] };
            read(&mut model, after);
            assert_eq!((model.unsent.is_empty(), model.arrived.len()), (arrives, arrives as usize));
        }
    }

    #[test]
    fn comments_last_until_their_message_is_known_to_have_arrived() {
        let (mut model, rx) = model(at_gate("aaa1"));
        model.receive(Incoming::Message(ServerMessage::Run(session().run().into())));
        let id = SessionId(3);
        model.open_session(id);
        let diff = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,2 @@\n\
            +first();\n+second();\n";
        let text = Rc::new(RefCell::new(DiffText::parse(diff)));
        let anchor = Anchor::at(&text.borrow(), 4..5).unwrap();
        model.open.as_mut().unwrap().diff = Some(("aaa".into(), text, false));
        model.comment(id, anchor.clone(), "¿por qué?".into());
        assert_eq!(model.comments_of(id)[0].lines, Some(4..5));
        assert!(model.take_changes().intersects(Changes::COMMENTS));

        let text = model.place_comments(id, "");
        for (answer, left) in [(Err(Problem::NotQueued.into()), 1), (Ok(Reply::Done), 0)] {
            rx.try_iter().for_each(drop);
            let message = Message { text: text.clone(), files: Default::default() };
            assert!(model.say(id, message));
            assert_eq!(model.comments_of(id).len(), 1, "sigue hasta que llega");
            let asked = sent(&rx)[0].id;
            reply(&mut model, asked, answer);
            assert_eq!(model.comments_of(id).len(), left);
        }

        model.comment(id, anchor, "otra".into());
        model.open.as_mut().unwrap().diff = None;
        model.follow_comments(id);
        assert!(model.comments_of(id)[0].outdated);
        model.receive(Incoming::Message(ServerMessage::RunRemoved { run: id.into() }));
        assert!(model.comments_of(id).is_empty());
    }

    #[test]
    fn the_queue_tells_what_arrived_and_gives_back_what_did_not_change() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let send = |model: &mut Model, message| model.receive(Incoming::Message(message));
        let id = SessionId(3);
        let queue = |texts: &[&str]| {
            let mut queue = Queue::default();
            texts.iter().for_each(|text| queue.add((*text).into(), vec![]).unwrap());
            ServerMessage::Queue { run: id.into(), queue }
        };
        let read = |model: &mut Model| {
            let ask = |p: &Pending| matches!(p, Pending::Talk { .. });
            let asked = *model.pending.iter().find(|(_, p)| ask(p)).unwrap().0;
            reply(model, asked, Ok(transcript(vec![])));
        };
        send(&mut model, ServerMessage::Run(session().run().into()));
        send(&mut model, queue(&["de otra"]));
        assert!(model.open.is_none());
        for (after, arrives) in [(&["a", "a"][..], true), (&["a"][..], false)] {
            model.open_session(id);
            send(&mut model, queue(&["a"]));
            read(&mut model);
            let message = Message { text: "a".into(), files: Default::default() };
            assert!(model.say(id, message));
            model.receive(Incoming::Status(Status::Offline("corte".into())));
            assert_eq!(model.unsent.len(), 1);
            model.receive(Incoming::Status(Status::Online));
            model.open_session(id);
            send(&mut model, queue(after));
            read(&mut model);
            assert_eq!(model.unsent.is_empty(), arrives);
            assert_eq!(std::mem::take(&mut model.arrived).len(), arrives as usize);
            model.unsent.clear();
            model.unsure.clear();
            model.show(View::Home);
        }

        rx.try_iter().for_each(drop);
        let edit = QueueChange::Edit { message: 0, text: "b".into() };
        assert!(model.change_queue(id, edit));
        let asked = sent(&rx);
        reply(&mut model, asked[0].id, Err(Problem::NotQueued.into()));
        let back = Message { text: "b".into(), files: Default::default() };
        assert_eq!(model.unsent, [(id, back)]);
        assert!(model.notice.as_ref().unwrap().error);
    }

    #[test]
    fn the_chosen_engine_waits_for_the_daemon_without_going_back() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let old = session();
        let show = |model: &mut Model, session: Session| {
            model.receive(Incoming::Message(ServerMessage::Run(session.run().into())));
        };
        show(&mut model, old.clone());
        rx.try_iter().for_each(drop);
        let engine = |name| Engine::new(old.engine.backend, Some(name));
        let now = |model: &Model| model.session(old.id).unwrap().engine.clone();
        model.set_engine(old.id, old.engine.clone());
        assert!(sent(&rx).is_empty(), "elegir el mismo no pide nada");
        model.set_engine(old.id, engine("uno"));
        model.set_engine(old.id, engine("dos"));
        show(&mut model, Session { engine: engine("uno"), ..old.clone() });
        assert_eq!(now(&model), engine("dos"));
        let asked = sent(&rx);
        let mut reply = |id, result| {
            model.receive(Incoming::Message(ServerMessage::Reply { id, result }));
        };
        reply(asked[0].id, Ok(Reply::Done));
        reply(asked[1].id, Err(Failure::other("no")));
        assert_eq!(now(&model), engine("uno"));
        show(&mut model, old.clone());
        assert_eq!(now(&model), old.engine);
    }

    #[test]
    fn late_branches_of_another_place_are_ignored() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let place = |path: &str| Place::Folder { repo: path.into() };
        let reply = |name: &str| {
            let branch = Branch { name: name.into(), worktree: None };
            Ok(Reply::Branches { current: Some(name.into()), branches: vec![branch] })
        };
        model.read_branches(place("/uno"));
        model.read_branches(place("/dos"));
        let ids: Vec<_> = {
            let mut ids: Vec<_> = model.pending.keys().copied().collect();
            ids.sort();
            ids[ids.len() - 2..].to_vec()
        };
        model.receive(Incoming::Message(ServerMessage::Reply { id: ids[1], result: reply("dos") }));
        model.receive(Incoming::Message(ServerMessage::Reply { id: ids[0], result: reply("uno") }));
        let found = model.branches.as_ref().unwrap();
        assert_eq!((found.current.as_deref(), &found.note), (Some("dos"), &None));
    }

    #[test]
    fn only_github_links_open() {
        assert!(github_url("https://github.com/a/b/pull/1"));
        for bad in [
            "http://github.com/a",
            "https://github.com.evil.io/",
            "https://github.com/",
            "https://github.com/a b",
            "file:///etc/passwd",
        ] {
            assert!(!github_url(bad), "{bad}");
        }
    }
}
