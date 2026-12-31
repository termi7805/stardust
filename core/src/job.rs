use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    DeliveryKind, Failure, Notice, PermissionMode, Problem, SessionId, Spent, ToolStep, Verdict,
    WorktreeId,
    run::{Ask, Id, Need, Outcome, RunId},
    spec::{JobSpec, NodeId, NodeKind, NodeSpec, SpecError},
    workflow::finds_nothing,
};

const MAX_PAST: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub u32);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "J-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Queued,
    Running,
    Checkpoint,
    Verified,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Decide,
    Review,
    Repair,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attention {
    pub kind: AttentionKind,
    pub node: NodeId,
    pub since: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Checkpoint,
    Fault,
    Completed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(flatten)]
    pub spec: NodeSpec,
    pub status: NodeStatus,
    pub attempt: u32,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    #[serde(default)]
    pub past: Vec<Past>,
    pub steps: Vec<ToolStep>,
    #[serde(default)]
    pub dropped: u64,
    #[serde(default)]
    pub kept: Vec<ToolStep>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(flatten)]
    pub spent: Spent,
    #[serde(default)]
    pub past_cost_usd: Option<f64>,
    pub diff: DiffStat,
    pub commit: Option<String>,
    pub summary: String,
    pub error: Option<Failure>,
    #[serde(default)]
    pub questions: Vec<String>,
    pub log_lines: u64,
    pub directives: Vec<String>,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default)]
    pub wanted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Past {
    pub number: u32,
    pub started_at: u64,
    pub ended_at: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub spec: JobHeader,
    pub nodes: Vec<Node>,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobHeader {
    pub name: String,
    #[serde(default)]
    pub task: String,
    pub repo: std::path::PathBuf,
    pub base_branch: String,
    #[serde(default)]
    pub delivery: DeliveryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    pub edges: Vec<crate::spec::EdgeSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Spawn,
    Started,
    Tool,
    Handoff,
    Gate,
    Merged,
    Fault,
    Retry,
    Directive,
    Cancelled,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Subject {
    System,
    Run { run: RunId, step: Option<Id> },
    Worktree { worktree: WorktreeId },
}

impl Subject {
    pub fn step(&self) -> Option<&Id> {
        if let Self::Run { step, .. } = self { step.as_ref() } else { None }
    }
}

impl From<SessionId> for Subject {
    fn from(session: SessionId) -> Self {
        Self::Run { run: session.into(), step: None }
    }
}

impl From<WorktreeId> for Subject {
    fn from(worktree: WorktreeId) -> Self {
        Self::Worktree { worktree }
    }
}

impl From<JobId> for Subject {
    fn from(job: JobId) -> Self {
        Self::Run { run: job.into(), step: None }
    }
}

impl From<(JobId, &NodeId)> for Subject {
    fn from((job, node): (JobId, &NodeId)) -> Self {
        Self::Run { run: job.into(), step: Some(node.into()) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at: u64,
    pub about: Subject,
    pub kind: EventKind,
    pub notice: Notice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    Start,
    Approve,
    Reject,
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionError {
    UnknownNode(NodeId),
    Invalid { node: NodeId, status: NodeStatus, action: Verb },
    StaleAttempt,
    DownstreamRunning(NodeId),
    AlreadyDelivered,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for TransitionError {}

type Result<T = (), E = TransitionError> = std::result::Result<T, E>;

impl Node {
    pub(crate) fn new(spec: NodeSpec) -> Self {
        Self {
            spec,
            status: NodeStatus::Queued,
            attempt: 0,
            started_at: None,
            ended_at: None,
            past: vec![],
            steps: vec![],
            dropped: 0,
            kept: vec![],
            model: None,
            spent: Spent::default(),
            past_cost_usd: None,
            diff: DiffStat::default(),
            commit: None,
            summary: String::new(),
            error: None,
            questions: vec![],
            log_lines: 0,
            directives: vec![],
            skipped: false,
            wanted: false,
            verdict: None,
        }
    }

    pub fn is_unresolved(&self) -> bool {
        let pending = self.verdict.as_ref().is_some_and(|verdict| !verdict.is_clean());
        pending && !self.skipped && self.status == NodeStatus::Verified
    }

    pub fn need_id(&self) -> Id {
        u64::from(self.attempt).into()
    }

    pub fn need(&self) -> Option<Need> {
        let ask = match self.status {
            NodeStatus::Checkpoint => Ask::Approve { commit: self.commit.clone() },
            NodeStatus::Failed if !self.questions.is_empty() => {
                Ask::Questions { questions: self.questions.clone() }
            }
            _ => return None,
        };
        let at = self.ended_at.or(self.started_at).unwrap_or_default();
        Some(Need { id: self.need_id(), at, ask, settled: false })
    }
}

impl Job {
    pub fn new(id: JobId, spec: JobSpec, now: u64) -> Result<Self, SpecError> {
        spec.validate()?;
        let workflow = spec.workflow.for_task(&spec.task);
        let nodes = workflow.nodes.into_iter().map(Node::new).collect();
        let spec = JobHeader {
            name: spec.name,
            task: spec.task,
            repo: spec.repo,
            base_branch: spec.base_branch,
            delivery: spec.delivery,
            permission_mode: spec.permission_mode,
            edges: workflow.edges,
        };
        Ok(Self { id, spec, nodes, created_at: now })
    }

    pub fn status(&self) -> JobStatus {
        let any = |s| self.nodes.iter().any(|n| n.status == s);
        if any(NodeStatus::Failed) {
            JobStatus::Fault
        } else if any(NodeStatus::Checkpoint) {
            JobStatus::Checkpoint
        } else if self.nodes.iter().all(|n| n.status == NodeStatus::Verified) {
            JobStatus::Completed
        } else if self.nodes.iter().all(|n| n.status == NodeStatus::Queued) {
            JobStatus::Queued
        } else {
            JobStatus::Running
        }
    }

    pub fn node(&self, id: &NodeId) -> Result<&Node> {
        self.nodes
            .iter()
            .find(|n| n.spec.id == *id)
            .ok_or_else(|| TransitionError::UnknownNode(id.clone()))
    }

    pub fn node_mut(&mut self, id: &NodeId) -> Result<&mut Node> {
        self.nodes
            .iter_mut()
            .find(|n| n.spec.id == *id)
            .ok_or_else(|| TransitionError::UnknownNode(id.clone()))
    }

    pub fn upstream<'a>(&'a self, id: &'a NodeId) -> impl Iterator<Item = &'a Node> {
        self.nodes
            .iter()
            .filter(move |n| self.spec.edges.iter().any(|e| e.from == n.spec.id && e.to == *id))
    }

    pub fn folder_of<'a>(&'a self, node: &'a NodeId) -> &'a NodeId {
        let mut head = node;
        loop {
            let mut incoming = self.spec.edges.iter().filter(|e| e.to == *head);
            let (Some(edge), None) = (incoming.next(), incoming.next()) else { return head };
            if self.spec.edges.iter().filter(|e| e.from == edge.from).count() != 1 {
                return head;
            }
            head = &edge.from;
        }
    }

    pub fn delivers_on_approve(&self, id: &NodeId) -> bool {
        self.node(id).is_ok_and(|n| n.spec.kind == NodeKind::Gate)
            && !self.spec.edges.iter().any(|e| e.from == *id)
    }

    pub fn is_ready(&self, id: &NodeId) -> bool {
        self.node(id).is_ok_and(|n| n.status == NodeStatus::Queued)
            && self.upstream(id).all(|n| n.status == NodeStatus::Verified)
    }

    pub fn start(&mut self, id: &NodeId, now: u64) -> Result<u32> {
        if !self.is_ready(id) {
            let status = self.node(id)?.status;
            return Err(TransitionError::Invalid { node: id.clone(), status, action: Verb::Start });
        }
        let node = self.node_mut(id)?;
        node.reset();
        node.status = NodeStatus::Running;
        node.attempt += 1;
        node.started_at = Some(now);
        Ok(node.attempt)
    }

    pub fn has_nothing_to_do(&self, id: &NodeId) -> bool {
        self.is_ready(id) && self.spared(id).is_some()
    }

    fn spared(&self, id: &NodeId) -> Option<()> {
        let node = self.node(id).ok()?;
        let review = self.node(node.spec.needs_findings.as_ref()?).ok()?;
        let found_nothing = review.status == NodeStatus::Verified
            && review.spec.is_read_only()
            && finds_nothing(&review.summary);
        let asked_for = node.wanted || !node.directives.is_empty();
        let folder = |node: &Node| self.folder_of(&node.spec.id).clone();
        let same_folder = folder(review) == folder(node);
        let mut between = self.between(&review.spec.id, id);
        if asked_for || !found_nothing || !same_folder || !between.all(|n| n.skipped) {
            return None;
        }
        let NodeKind::Command { run, .. } = &node.spec.kind else { return Some(()) };
        let passed = |gate: &&Node| {
            matches!(&gate.spec.kind, NodeKind::Command { run: same, .. } if same == run)
                && gate.status == NodeStatus::Verified
                && !gate.skipped
                && folder(gate) == folder(review)
                && self.with_descendants(&gate.spec.id).contains(&review.spec.id)
                && self.between(&gate.spec.id, &review.spec.id).all(|n| n.spec.is_read_only())
        };
        self.nodes.iter().find(passed).map(|_| ())
    }

    fn between<'a>(
        &'a self,
        from: &NodeId,
        to: &NodeId,
    ) -> impl Iterator<Item = &'a Node> + use<'a> {
        let after = self.with_descendants(from);
        let (from, to) = (from.clone(), to.clone());
        self.nodes.iter().filter(move |n: &&'a Node| {
            let id = &n.spec.id;
            *id != from
                && *id != to
                && after.contains(id)
                && self.with_descendants(id).contains(&to)
        })
    }

    pub fn skip(&mut self, id: &NodeId, now: u64) -> Result<Option<String>> {
        let commit = self.upstream(id).find_map(|n| n.commit.clone());
        self.start(id, now)?;
        let node = self.node_mut(id)?;
        node.status = NodeStatus::Verified;
        node.ended_at = Some(now);
        node.commit = commit.clone();
        node.skipped = true;
        Ok(commit)
    }

    pub fn skipped(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| n.skipped)
    }

    pub fn running_mut(&mut self, id: &NodeId, attempt: u32) -> Result<&mut Node> {
        let node = self.node_mut(id)?;
        if node.attempt != attempt || node.status != NodeStatus::Running {
            return Err(TransitionError::StaleAttempt);
        }
        Ok(node)
    }

    pub fn finish(
        &mut self,
        id: &NodeId,
        attempt: u32,
        commit: String,
        diff: DiffStat,
        summary: String,
        now: u64,
    ) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.commit = Some(commit);
        node.diff = diff;
        node.summary = summary;
        let stuck = node.verdict.as_ref().is_some_and(|verdict| verdict.trouble.is_some());
        if node.spec.kind == NodeKind::Gate || stuck {
            node.status = NodeStatus::Checkpoint;
        } else {
            node.status = NodeStatus::Verified;
            node.ended_at = Some(now);
        }
        Ok(())
    }

    pub fn fail(&mut self, id: &NodeId, attempt: u32, error: Failure, now: u64) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.set_failed(error, now);
        Ok(())
    }

    pub fn ask(&mut self, id: &NodeId, attempt: u32, questions: Vec<String>, now: u64) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.set_failed(Problem::NeedsDecision.into(), now);
        node.questions = questions;
        Ok(())
    }

    pub fn attention(&self) -> Option<Attention> {
        self.attentions().into_iter().next()
    }

    pub fn attentions(&self) -> Vec<Attention> {
        let kind = |n: &Node| match n.status {
            NodeStatus::Checkpoint => Some(AttentionKind::Review),
            NodeStatus::Failed if !n.questions.is_empty() => Some(AttentionKind::Decide),
            NodeStatus::Failed => Some(AttentionKind::Repair),
            _ => None,
        };
        let asks = self.nodes.iter().filter_map(|n| {
            let since = n.ended_at.or(n.started_at).unwrap_or(self.created_at);
            Some(Attention { kind: kind(n)?, node: n.spec.id.clone(), since })
        });
        let mut all: Vec<_> = asks.collect();
        all.sort_by_key(|a| (a.kind, a.since));
        if let Some(broken) = all.iter().position(|a| a.kind == AttentionKind::Repair) {
            all.truncate(broken + 1);
        }
        all
    }

    fn checkpoint_mut(&mut self, id: &NodeId, action: Verb) -> Result<&mut Node> {
        let node = self.node_mut(id)?;
        if node.status != NodeStatus::Checkpoint {
            return Err(TransitionError::Invalid { node: id.clone(), status: node.status, action });
        }
        Ok(node)
    }

    pub fn approve(&mut self, id: &NodeId, now: u64) -> Result {
        let node = self.checkpoint_mut(id, Verb::Approve)?;
        node.status = NodeStatus::Verified;
        node.ended_at = Some(now);
        Ok(())
    }

    pub fn reject(&mut self, id: &NodeId, reason: String, now: u64) -> Result {
        self.checkpoint_mut(id, Verb::Reject)?.set_failed(Problem::Rejected { reason }.into(), now);
        Ok(())
    }

    pub fn retry(&mut self, id: &NodeId) -> Result<Vec<NodeId>> {
        let node = self.node(id)?;
        let again = match node.status {
            NodeStatus::Failed | NodeStatus::Verified => true,
            NodeStatus::Checkpoint => node.spec.kind.is_security(),
            NodeStatus::Queued | NodeStatus::Running => false,
        };
        if !again {
            return Err(TransitionError::Invalid {
                node: id.clone(),
                status: node.status,
                action: Verb::Retry,
            });
        }
        let delivered =
            |n: &Node| n.status == NodeStatus::Verified && self.delivers_on_approve(&n.spec.id);
        if self.nodes.iter().any(delivered) {
            return Err(TransitionError::AlreadyDelivered);
        }
        let affected = self.requeue(id)?;
        self.node_mut(id)?.wanted = true;
        Ok(affected)
    }

    pub(crate) fn requeue(&mut self, id: &NodeId) -> Result<Vec<NodeId>> {
        let affected = self.with_descendants(id);
        let running = |id: &&NodeId| self.node(id).is_ok_and(|n| n.status == NodeStatus::Running);
        if let Some(id) = affected.iter().find(running) {
            return Err(TransitionError::DownstreamRunning(id.clone()));
        }
        for again in &affected {
            let node = self.node_mut(again)?;
            node.reset();
            node.wanted = false;
            node.status = NodeStatus::Queued;
        }
        Ok(affected)
    }

    fn with_descendants(&self, id: &NodeId) -> Vec<NodeId> {
        let mut found = vec![id.clone()];
        let mut next = 0;
        while next < found.len() {
            for e in &self.spec.edges {
                if e.from == found[next] && !found.contains(&e.to) {
                    found.push(e.to.clone());
                }
            }
            next += 1;
        }
        found
    }

    pub fn recover(&mut self, now: u64) -> Vec<NodeId> {
        let mut lost = vec![];
        for node in &mut self.nodes {
            if node.status == NodeStatus::Running {
                node.set_failed(Problem::Interrupted.into(), now);
                lost.push(node.spec.id.clone());
            }
        }
        lost
    }
}

impl Job {
    pub fn cost_usd(&self) -> Option<f64> {
        let all = self.nodes.iter().flat_map(|n| [n.spent.cost_usd, n.past_cost_usd]);
        all.flatten().reduce(|a, b| a + b)
    }
}

impl Node {
    fn reset(&mut self) {
        if let Some(started_at) = self.started_at {
            let ended_at = self.ended_at.unwrap_or(started_at);
            let outcome = self.outcome().unwrap_or(Outcome::Stopped);
            self.past.push(Past { number: self.attempt, started_at, ended_at, outcome });
            self.past.drain(..self.past.len().saturating_sub(MAX_PAST));
        }
        self.started_at = None;
        self.ended_at = None;
        self.steps.clear();
        self.dropped = 0;
        self.kept.clear();
        self.model = None;
        let now = std::mem::take(&mut self.spent).cost_usd;
        self.past_cost_usd = self.past_cost_usd.into_iter().chain(now).reduce(|a, b| a + b);
        self.diff = DiffStat::default();
        self.commit = None;
        self.summary.clear();
        self.error = None;
        self.questions.clear();
        self.log_lines = 0;
        self.skipped = false;
        self.verdict = None;
    }

    fn set_failed(&mut self, error: Failure, now: u64) {
        let outcome = if error.is_stop() { Outcome::Stopped } else { Outcome::Failed };
        self.status = NodeStatus::Failed;
        self.error = Some(error);
        self.ended_at = Some(now);
        for step in self.steps.iter_mut().chain(&mut self.kept) {
            step.call.stop(now, outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> NodeId {
        s.try_into().unwrap()
    }

    fn job() -> Job {
        Job::new(JobId(1), crate::test_spec(), 0).unwrap()
    }

    fn pass(wf: &mut Job, node: &str) {
        let attempt = wf.start(&id(node), 1).unwrap();
        wf.finish(&id(node), attempt, "abc".into(), DiffStat::default(), "ok".into(), 2).unwrap();
    }

    #[test]
    fn happy_path_waits_for_human() {
        let mut wf = job();
        assert_eq!(wf.status(), JobStatus::Queued);
        assert!(wf.start(&id("work"), 1).is_err(), "work depende de plan");
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        assert_eq!(wf.status(), JobStatus::Checkpoint);
        wf.approve(&id("gate"), 3).unwrap();
        assert_eq!(wf.status(), JobStatus::Completed);
        assert!(wf.approve(&id("gate"), 4).is_err(), "aprobar dos veces no reabre el gate");
        assert_eq!(wf.retry(&id("work")), Err(TransitionError::AlreadyDelivered));
    }

    fn reviewed(answer: &str) -> Job {
        let spec = JobSpec {
            workflow: crate::Workflow::standard("", "check", &crate::Engines::recommended()),
            ..crate::test_spec()
        };
        let mut wf = Job::new(JobId(1), spec, 0).unwrap();
        for node in ["context", "implement", "gate", "review"] {
            let attempt = wf.start(&id(node), 1).unwrap();
            let text = if node == "review" { answer } else { "ok" }.to_owned();
            wf.finish(&id(node), attempt, "abc".into(), DiffStat::default(), text, 2).unwrap();
        }
        wf
    }

    #[test]
    fn nothing_critical_skips_the_fixes_and_the_final_gate() {
        let mut wf = reviewed("Bien.\nCRITICAL: 0");
        assert!(!wf.has_nothing_to_do(&id("final-gate")), "aún no le toca");
        for node in ["fixes", "final-gate"] {
            assert!(wf.has_nothing_to_do(&id(node)), "{node}");
            assert_eq!(wf.skip(&id(node), 3).unwrap().as_deref(), Some("abc"));
        }
        assert!(!wf.has_nothing_to_do(&id("approval")) && wf.is_ready(&id("approval")));
        assert_eq!(wf.skipped().count(), 2);

        wf.retry(&id("final-gate")).unwrap();
        assert!(!wf.has_nothing_to_do(&id("final-gate")), "la persona ha pedido repetirla");
        wf.retry(&id("fixes")).unwrap();
        assert!(!wf.has_nothing_to_do(&id("fixes")));
        pass(&mut wf, "fixes");
        assert!(!wf.has_nothing_to_do(&id("final-gate")), "las correcciones se han ejecutado");
        wf.retry(&id("review")).unwrap();
        let attempt = wf.start(&id("review"), 5).unwrap();
        let (stat, text) = (DiffStat::default(), "CRITICAL: 0".to_owned());
        wf.finish(&id("review"), attempt, "abc".into(), stat, text, 6).unwrap();
        assert!(wf.has_nothing_to_do(&id("fixes")), "decide la revisión nueva");
    }

    #[test]
    fn in_doubt_nothing_is_skipped() {
        for answer in ["", "Bien.", "CRITICAL: 1"] {
            assert!(!reviewed(answer).has_nothing_to_do(&id("fixes")), "{answer}");
        }
        let clean = || reviewed("CRITICAL: 0");
        let mut told = clean();
        told.node_mut(&id("fixes")).unwrap().directives.push("mira esto".into());
        assert!(!told.has_nothing_to_do(&id("fixes")));
        let mut other = clean();
        other.skip(&id("fixes"), 3).unwrap();
        let kind = NodeKind::Command { run: "other".into(), fix: None };
        other.node_mut(&id("gate")).unwrap().spec.kind = kind;
        assert!(!other.has_nothing_to_do(&id("final-gate")), "no ha pasado esa comprobación");
        let mut old = clean();
        old.nodes.iter_mut().for_each(|n| n.spec.needs_findings = None);
        assert!(!old.has_nothing_to_do(&id("fixes")), "un job de antes no se salta nada");
    }

    #[test]
    fn retry_requeues_descendants_only() {
        let mut wf = job();
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        wf.reject(&id("gate"), "falta un test".into(), 3).unwrap();
        assert_eq!(wf.status(), JobStatus::Fault);
        assert_eq!(wf.retry(&id("work")).unwrap(), [id("work"), id("verify"), id("gate")]);
        assert_eq!(wf.node(&id("plan")).unwrap().status, NodeStatus::Verified);
        assert!(wf.is_ready(&id("work")));
        assert!(!wf.is_ready(&id("verify")));
    }

    #[test]
    fn late_results_from_old_attempts_are_ignored() {
        let mut wf = job();
        let old = wf.start(&id("plan"), 1).unwrap();
        wf.running_mut(&id("plan"), old).unwrap().spent.cost_usd = Some(0.25);
        wf.fail(&id("plan"), old, Failure::other("timeout"), 2).unwrap();
        wf.retry(&id("plan")).unwrap();
        assert_eq!(wf.cost_usd(), Some(0.25), "reintentar no borra lo gastado");
        let new = wf.start(&id("plan"), 3).unwrap();
        assert_ne!(old, new);
        let late = wf.finish(&id("plan"), old, "abc".into(), DiffStat::default(), String::new(), 4);
        assert_eq!(late, Err(TransitionError::StaleAttempt));
    }

    #[test]
    fn retry_refuses_while_downstream_runs() {
        let mut wf = job();
        pass(&mut wf, "plan");
        wf.start(&id("work"), 3).unwrap();
        assert_eq!(wf.retry(&id("plan")), Err(TransitionError::DownstreamRunning(id("work"))));
    }

    #[test]
    fn recover_fails_running_nodes() {
        let mut wf = job();
        wf.start(&id("plan"), 1).unwrap();
        assert_eq!(wf.recover(2), [id("plan")]);
        assert_eq!(wf.status(), JobStatus::Fault);
    }

    #[test]
    fn questions_are_answered_with_a_retry() {
        let mut wf = job();
        assert_eq!(wf.attention(), None);
        let attempt = wf.start(&id("plan"), 1).unwrap();
        wf.ask(&id("plan"), attempt, vec!["¿A o B?".into()], 2).unwrap();
        let attention = wf.attention().unwrap();
        assert_eq!((attention.kind, attention.since), (AttentionKind::Decide, 2));
        wf.retry(&id("plan")).unwrap();
        assert!(wf.node(&id("plan")).unwrap().questions.is_empty());
        assert_eq!(wf.attention(), None);
    }

    #[test]
    fn failures_and_gates_ask_for_different_acts() {
        let mut wf = job();
        let attempt = wf.start(&id("plan"), 1).unwrap();
        wf.fail(&id("plan"), attempt, Failure::other("timeout"), 2).unwrap();
        assert_eq!(wf.attention().unwrap().kind, AttentionKind::Repair);
        wf.retry(&id("plan")).unwrap();
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        assert_eq!(wf.attention().unwrap().kind, AttentionKind::Review);
    }
}
