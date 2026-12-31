use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{
    Abilities, Ask, Attempt, Change, Changes, Content, End, Entry, Id, Link, Need, Outcome, Parent,
    Run, RunId, Step, StepInfo, StepKind, Transcript, Write,
};
use crate::{
    DeliveryKind, DiffStat, EdgeSpec, Job, Node, NodeId, NodeKind, NodeSpec, NodeStatus, Past,
    PermissionMode, Problem, Role, Spent, ToolCall, ToolEnd, ToolKind, ToolStep, Verdict,
    job::JobHeader,
};

const MAX_TOOLS: usize = 200;
const MAX_ASKED_BYTES: usize = 32 * 1024;
const MAX_INSIDE: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    pub run: Run,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub task: String,
    pub repo: PathBuf,
    pub base_branch: String,
    pub delivery: DeliveryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    pub phases: Vec<Phase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Phase {
    pub id: NodeId,
    pub role: Role,
    pub kind: NodeKind,
    pub directives: Vec<String>,
    pub summary: String,
    pub tools: u64,
    pub last: Option<ToolStep>,
    pub past_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_findings: Option<NodeId>,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default)]
    pub wanted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
}

impl From<Run> for Outline {
    fn from(run: Run) -> Self {
        Self { run, plan: None }
    }
}

impl From<&Job> for Outline {
    fn from(job: &Job) -> Self {
        let can = Abilities {
            answer: true,
            approve: true,
            decide: true,
            retry: true,
            cancel: true,
            ..Abilities::default()
        };
        let link = |edge: &EdgeSpec| Link {
            from: (&edge.from).into(),
            to: (&edge.to).into(),
            label: edge.label.clone(),
        };
        let run = Run {
            id: RunId::Workflow(job.id),
            program: None,
            title: job.spec.name.clone(),
            project: None,
            archived: false,
            mode: job.spec.permission_mode.unwrap_or_default(),
            own_mode: job.spec.permission_mode.is_some(),
            can,
            connected: true,
            created_at: job.created_at,
            closed_at: None,
            steps: job.nodes.iter().flat_map(steps).collect(),
            links: job.spec.edges.iter().map(link).collect(),
        };
        let phase = |node: &Node| Phase {
            id: node.spec.id.clone(),
            role: node.spec.role,
            kind: node.spec.kind.clone(),
            directives: node.directives.clone(),
            summary: node.summary.clone(),
            tools: node.tools(),
            last: node.steps.last().map(ToolStep::brief),
            past_cost_usd: node.past_cost_usd,
            needs_findings: node.spec.needs_findings.clone(),
            skipped: node.skipped,
            wanted: node.wanted,
            verdict: node.verdict.clone(),
        };
        let plan = Plan {
            task: job.spec.task.clone(),
            repo: job.spec.repo.clone(),
            base_branch: job.spec.base_branch.clone(),
            delivery: job.spec.delivery,
            permission_mode: job.spec.permission_mode,
            phases: job.nodes.iter().map(phase).collect(),
        };
        Self { run, plan: Some(plan) }
    }
}

impl Outline {
    pub fn trim(&mut self) {
        let steps = &mut self.run.steps;
        steps.retain(|step| step.info.parent.is_none());
        for step in steps {
            step.attempts.drain(..step.attempts.len().saturating_sub(1));
        }
    }

    pub fn job(self) -> Option<Job> {
        let Self { run, plan: Some(plan) } = self else { return None };
        let RunId::Workflow(id) = run.id else { return None };
        let node = |phase: Phase| {
            let step = run.step(&(&phase.id).into())?;
            let own = |inside: &&Step| {
                let mut above = inside.info.parent.as_ref();
                while let Some(next) = above.and_then(|above| run.step(&above.step)) {
                    if next.info.id == step.info.id {
                        return true;
                    }
                    above = next.info.parent.as_ref();
                }
                false
            };
            Some(node(phase, step, run.steps.iter().filter(own).filter_map(tool).collect()))
        };
        let nodes = plan.phases.into_iter().map(node).collect::<Option<Vec<_>>>()?;
        let edge = |link: Link| {
            let end = |id: Id| NodeId::try_from(String::from(id)).ok();
            Some(EdgeSpec { from: end(link.from)?, to: end(link.to)?, label: link.label })
        };
        let spec = JobHeader {
            name: run.title,
            task: plan.task,
            repo: plan.repo,
            base_branch: plan.base_branch,
            delivery: plan.delivery,
            permission_mode: plan.permission_mode,
            edges: run.links.into_iter().map(edge).collect::<Option<_>>()?,
        };
        (!nodes.is_empty()).then_some(Job { id, spec, nodes, created_at: run.created_at })
    }
}

impl Node {
    pub fn tools(&self) -> u64 {
        self.dropped + self.steps.len() as u64
    }

    pub fn begin(&mut self, id: String, call: ToolCall) -> Write {
        let position = self.tools();
        if self.steps.len() >= MAX_TOOLS {
            let old = self.steps.remove(0);
            self.dropped += 1;
            if self.inside(&old).is_some() {
                self.kept.push(old);
                let extra = self.kept.len().saturating_sub(MAX_INSIDE);
                self.kept.drain(..extra);
            }
        }
        self.steps.push(ToolStep { id, call: call.clone(), spent: None });
        entry(position, Change::Add { content: Content::Tool(call) })
    }

    pub fn end(&mut self, id: &str, end: ToolEnd) -> Option<Write> {
        let open = |step: &ToolStep| step.id == id && step.call.ended.is_none();
        if let Some(at) = self.steps.iter().rposition(open) {
            self.steps[at].call.end(end);
            return Some(entry(self.dropped + at as u64, Change::ToolEnded { end }));
        }
        let kept = self.kept.iter_mut().rfind(|step| open(step));
        kept.into_iter().for_each(|step| step.call.end(end));
        None
    }

    pub fn ask(&mut self, id: &str, text: &str) -> Option<Write> {
        let at = self.steps.iter().rposition(|step| step.id == id)?;
        let call = &mut self.steps[at].call;
        let room = MAX_ASKED_BYTES.saturating_sub(call.asked.len());
        let text = &text[..text.floor_char_boundary(room)];
        let offset = call.asked.len() as u64;
        call.asked.push_str(text);
        let change = Change::Text { offset, text: text.into() };
        (!text.is_empty()).then(|| entry(self.dropped + at as u64, change))
    }

    pub fn spend(&mut self, id: &str, spent: Spent) {
        let all = self.kept.iter_mut().chain(&mut self.steps);
        all.filter(|step| step.id == id).for_each(|step| step.spent = Some(spent));
    }

    pub fn transcript(&self) -> Transcript {
        let entry = |(at, step): (usize, &ToolStep)| Entry {
            id: (self.dropped + at as u64).into(),
            content: Content::Tool(step.call.clone()),
        };
        let entries = self.steps.iter().enumerate().map(entry).collect();
        Transcript { first: self.dropped, entries, ..Transcript::default() }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        match self.status {
            NodeStatus::Verified => Some(Outcome::Done),
            NodeStatus::Failed => Some(match &self.error {
                Some(error) if error.is_stop() => Outcome::Stopped,
                error => error.as_ref().map_or(Outcome::Failed, Outcome::after),
            }),
            NodeStatus::Queued | NodeStatus::Running | NodeStatus::Checkpoint => None,
        }
    }

    fn inside(&self, tool: &ToolStep) -> Option<StepKind> {
        let repeats = self.spec.kind.fix().is_some();
        let own = tool.id.strip_prefix(self.spec.id.as_str()).filter(|_| repeats);
        match own {
            Some(rest) if rest.starts_with(':') => Some(StepKind::Command),
            Some(rest) if rest.starts_with('/') && !rest.contains(':') => Some(StepKind::Agent),
            _ => (tool.call.kind == ToolKind::Subagent).then_some(StepKind::Agent),
        }
    }
}

fn entry(position: u64, change: Change) -> Write {
    Write::Entry { position, id: position.into(), change }
}

fn steps(node: &Node) -> Vec<Step> {
    let engine = match &node.spec.kind {
        NodeKind::Agent { engine, .. } => Some(engine.clone()),
        _ => None,
    };
    let info = StepInfo {
        id: (&node.spec.id).into(),
        parent: None,
        name: node.spec.name.clone(),
        kind: match &node.spec.kind {
            NodeKind::Agent { .. } => StepKind::Agent,
            NodeKind::Command { .. } | NodeKind::Security { .. } => StepKind::Command,
            NodeKind::Gate => StepKind::Gate,
        },
        engine,
        worktree: None,
    };
    let past = |past: &Past| Attempt {
        started_at: Some(past.started_at),
        ended: Some(End { at: past.ended_at, outcome: past.outcome, error: None }),
        ..blank(past.number)
    };
    let attempts = node.past.iter().map(past).chain([attempt(node)]).collect();
    let mut found = vec![Step { info, attempts }];
    let tools: Vec<_> = node.kept.iter().chain(&node.steps).collect();
    let inside = tools.into_iter().filter_map(|tool| Some((tool, node.inside(tool)?)));
    let inside: Vec<_> = inside.collect();
    for (tool, kind) in inside.iter().skip(inside.len().saturating_sub(MAX_INSIDE)) {
        let Ok(id) = Id::try_from(tool.id.as_str()) else { continue };
        if found.iter().any(|step| step.info.id == id) {
            continue;
        }
        let above = tool.id.rsplit_once(':').map(|(above, _)| above);
        let above = found[1..].iter().find(|step| Some(step.info.id.as_str()) == above);
        let parent = match above {
            Some(step) => Parent { step: step.info.id.clone(), attempt: 1 },
            None => Parent { step: (&node.spec.id).into(), attempt: node.attempt },
        };
        found.push(child(node, tool, *kind, id, parent));
    }
    found
}

fn child(node: &Node, tool: &ToolStep, kind: StepKind, id: Id, parent: Parent) -> Step {
    let call = &tool.call;
    let started_at = call.started_at.or(node.started_at).unwrap_or_default();
    let ended = match (call.ended, node.status) {
        (None, NodeStatus::Running) => None,
        (None, _) => Some(ToolEnd::new(None, false)),
        (ended, _) => ended,
    };
    let ended = ended.map(|end| End {
        at: end.at.or(node.ended_at).unwrap_or(started_at).max(started_at),
        outcome: match (end.stopped, end.failed) {
            (true, _) => Outcome::Stopped,
            (false, true) => Outcome::Failed,
            (false, false) => Outcome::Done,
        },
        error: None,
    });
    let name = if call.detail.trim().is_empty() { &call.tool } else { &call.detail };
    let own = kind == StepKind::Agent && parent.step.as_str() == node.spec.id.as_str();
    let engine = node.spec.kind.fix().filter(|_| own).map(|fix| fix.engine.clone());
    let info =
        StepInfo { id, parent: Some(parent), name: name.clone(), kind, engine, worktree: None };
    let Spent { tokens, cost_usd } = tool.spent.unwrap_or_default();
    let attempt = Attempt { started_at: Some(started_at), ended, tokens, cost_usd, ..blank(1) };
    Step { info, attempts: vec![attempt] }
}

fn blank(number: u32) -> Attempt {
    Attempt { transcript: None, ..Attempt::new(number) }
}

fn attempt(node: &Node) -> Attempt {
    if node.status == NodeStatus::Queued {
        return blank(node.attempt + 1);
    }
    let needs: Vec<_> = node.need().into_iter().collect();
    let at = node.ended_at.or(node.started_at).unwrap_or_default();
    let ended = node.outcome().filter(|_| needs.is_empty());
    let ended = ended.map(|outcome| End { at, outcome, error: node.error.clone() });
    let changes = node.commit.clone().map(|commit| Changes { commit, diff: node.diff });
    Attempt {
        started_at: node.started_at.or(Some(at)),
        ended,
        model: node.model.clone(),
        tokens: node.spent.tokens,
        cost_usd: node.spent.cost_usd,
        log_lines: node.log_lines,
        changes,
        needs,
        ..blank(node.attempt)
    }
}

fn tool(step: &Step) -> Option<ToolStep> {
    let now = step.current()?;
    let end = |end: &End| ToolEnd::after(Some(end.at), end.outcome);
    let call = ToolCall {
        kind: if step.info.kind == StepKind::Agent { ToolKind::Subagent } else { ToolKind::Run },
        tool: String::new(),
        detail: step.info.name.clone(),
        started_at: now.started_at,
        ended: now.ended.as_ref().map(end),
        ..ToolCall::default()
    };
    let spent = Spent { tokens: now.tokens, cost_usd: now.cost_usd };
    let spent = Some(spent).filter(|spent| *spent != Spent::default());
    Some(ToolStep { id: step.info.id.to_string(), call, spent })
}

fn node(phase: Phase, step: &Step, kept: Vec<ToolStep>) -> Node {
    let (now, before) = match step.attempts.split_last() {
        Some((now, before)) => (now.clone(), before),
        None => (blank(1), &[][..]),
    };
    let past = before.iter().filter_map(|old| {
        let end = old.ended.as_ref()?;
        let started_at = old.started_at.unwrap_or(end.at);
        Some(Past { number: old.number, started_at, ended_at: end.at, outcome: end.outcome })
    });
    let need = now.needs.into_iter().find(|need| !need.settled);
    let (status, ended_at, error, questions) = match (now.ended, need) {
        (Some(End { at, outcome: Outcome::Done, .. }), _) => {
            (NodeStatus::Verified, Some(at), None, vec![])
        }
        (Some(End { at, error, .. }), _) => (NodeStatus::Failed, Some(at), error, vec![]),
        (None, Some(Need { at, ask: Ask::Questions { questions }, .. })) => {
            (NodeStatus::Failed, Some(at), Some(Problem::NeedsDecision.into()), questions)
        }
        (None, Some(Need { ask: Ask::Permission { .. }, .. })) => {
            (NodeStatus::Running, None, None, vec![])
        }
        (None, Some(_)) => (NodeStatus::Checkpoint, None, None, vec![]),
        (None, None) if now.started_at.is_none() => (NodeStatus::Queued, None, None, vec![]),
        (None, None) => (NodeStatus::Running, None, None, vec![]),
    };
    let (commit, diff) =
        now.changes.map_or((None, DiffStat::default()), |c| (Some(c.commit), c.diff));
    Node {
        spec: NodeSpec {
            id: phase.id,
            name: step.info.name.clone(),
            role: phase.role,
            kind: phase.kind,
            needs_findings: phase.needs_findings,
        },
        status,
        attempt: now.number.saturating_sub(u32::from(status == NodeStatus::Queued)),
        started_at: now.started_at,
        ended_at,
        dropped: phase.tools.saturating_sub(u64::from(phase.last.is_some())),
        steps: phase.last.into_iter().collect(),
        kept,
        past: past.collect(),
        model: now.model,
        spent: Spent { tokens: now.tokens, cost_usd: now.cost_usd },
        past_cost_usd: phase.past_cost_usd,
        diff,
        commit,
        summary: phase.summary,
        error,
        questions,
        log_lines: now.log_lines,
        directives: phase.directives,
        skipped: phase.skipped,
        wanted: phase.wanted,
        verdict: phase.verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Failure, FixLoop, JobId, protocol::ServerMessage};

    const PLAN: &str = "plan";

    fn id(s: &str) -> NodeId {
        s.try_into().unwrap()
    }

    fn job() -> Job {
        Job::new(JobId(1), crate::test_spec(), 5).unwrap()
    }

    fn sent(job: &Job) -> (Run, Job) {
        let message = serde_json::to_string(&ServerMessage::Run(job.into())).unwrap();
        let Ok(ServerMessage::Run(outline)) = serde_json::from_str(&message) else { panic!() };
        (outline.run.clone(), outline.job().unwrap())
    }

    fn check(job: &Job) -> Run {
        let (run, mut back) = sent(job);
        for (back, node) in back.nodes.iter_mut().zip(&job.nodes) {
            assert_eq!(back.tools(), node.tools());
            assert_eq!(back.steps.last(), node.steps.last());
            (back.steps, back.dropped, back.kept) =
                (node.steps.clone(), node.dropped, node.kept.clone());
        }
        assert_eq!(back, *job);
        run
    }

    fn call(kind: ToolKind, at: u64) -> ToolCall {
        ToolCall { kind, tool: "t".into(), started_at: Some(at), ..ToolCall::default() }
    }

    #[test]
    fn a_job_crosses_as_a_run_without_losing_anything() {
        let mut job = job();
        check(&job);
        let plan = id(PLAN);
        let attempt = job.start(&plan, 10).unwrap();
        let node = job.running_mut(&plan, attempt).unwrap();
        node.spent = Spent { tokens: Some(3), cost_usd: Some(0.5) };
        (node.model, node.log_lines) = (Some("m".into()), 7);
        node.directives.push("cuidado".into());
        node.begin("plan:0".into(), call(ToolKind::Read, 11));
        assert_eq!(check(&job).steps()[0].status(), super::super::Status::Working);

        job.ask(&plan, attempt, vec!["¿A?".into()], 20).unwrap();
        assert_eq!(check(&job).needs().count(), 1);
        job.retry(&plan).unwrap();
        let run = check(&job);
        assert_eq!(run.steps()[0].status(), super::super::Status::Pending);
        for error in [Problem::Stopped.into(), Failure::other("timeout")] {
            let attempt = job.start(&plan, 30).unwrap();
            job.fail(&plan, attempt, error, 40).unwrap();
            check(&job);
            job.retry(&plan).unwrap();
        }
        let past: Vec<_> =
            job.node(&plan).unwrap().past.iter().map(|p| (p.number, p.outcome)).collect();
        assert_eq!(past, [(1, Outcome::Failed), (2, Outcome::Stopped), (3, Outcome::Failed)]);

        for name in ["plan", "work", "verify", "gate"] {
            let attempt = job.start(&id(name), 50).unwrap();
            let diff = DiffStat { files: 1, added: 2, removed: 3 };
            job.finish(&id(name), attempt, "abc".into(), diff, "hecho".into(), 60).unwrap();
        }
        let run = check(&job);
        let (step, need) = run.needs().next().unwrap();
        assert_eq!((step.info.id.as_str(), need.id.as_str()), ("gate", "1"));
        let mut trimmed = Outline::from(&job);
        trimmed.trim();
        assert_eq!(trimmed.job().unwrap().nodes[0].past, []);
        job.approve(&id("gate"), 70).unwrap();
        check(&job);
        assert_eq!(run.links().len(), job.spec.edges.len());
    }

    #[test]
    fn rounds_and_subagents_are_steps_inside_even_after_many_tools() {
        let mut job = job();
        let plan = id(PLAN);
        let fix = FixLoop { max_attempts: 2, engine: Default::default() };
        let node = job.node_mut(&plan).unwrap();
        node.spec.kind = NodeKind::Command { run: "x".into(), fix: Some(fix) };
        let attempt = job.start(&plan, 10).unwrap();
        let node = job.running_mut(&plan, attempt).unwrap();
        for (name, kind) in [
            ("plan:0", ToolKind::Run),
            ("plan/1/1", ToolKind::Other),
            ("plan/1/1:0", ToolKind::Read),
            ("plan/1/1:1", ToolKind::Subagent),
        ] {
            node.begin(name.into(), call(kind, 11));
        }
        let failed = ToolEnd::new(Some(12), true);
        assert!(node.end("plan:0", failed).is_some());
        let spent = Spent { tokens: Some(9), cost_usd: Some(0.25) };
        node.spend("plan/1/1", spent);
        node.spent = spent;
        for n in 0..MAX_TOOLS {
            node.begin(format!("plan/1/1:{}", n + 2), call(ToolKind::Read, 13));
        }
        assert_eq!((node.steps.len(), node.dropped, node.kept.len()), (MAX_TOOLS, 4, 3));
        assert_eq!(node.transcript().next(), node.tools());
        assert_eq!(node.end("plan/1/1:1", failed), None, "ya no se sigue, pero acaba");

        let run = check(&job);
        let inside: Vec<_> = run.steps()[1..4]
            .iter()
            .map(|step| {
                let parent = step.info.parent.as_ref().unwrap().step.as_str();
                (step.info.id.as_str(), parent, step.info.kind, step.is_over())
            })
            .collect();
        let expected = [
            ("plan:0", PLAN, StepKind::Command, true),
            ("plan/1/1", PLAN, StepKind::Agent, false),
            ("plan/1/1:1", "plan/1/1", StepKind::Agent, true),
        ];
        assert_eq!(inside, expected);
        assert_eq!((run.tokens(), run.cost_usd()), (Some(9), Some(0.25)), "no se cuenta dos veces");
        let back = sent(&job).1;
        assert_eq!(back.nodes[0].kept[1].spent, Some(spent));
        let kept: Vec<_> = back.nodes[0].kept.iter().map(|step| step.id.as_str()).collect();
        assert_eq!(kept, ["plan:0", "plan/1/1", "plan/1/1:1"]);
    }
}
