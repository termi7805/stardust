use gpui::SharedString;
use stardust_core::{Job, Node, NodeId, NodeKind, NodeStatus, ToolStep};
use stardust_texts::t;

use crate::{
    graph::{Graph, Link, State, Step, Try},
    model::{Model, Tab, View, stopped},
    text::first_line,
    theme::{node_label, role_icon},
    ui::phases::{activity, engine_label, phase_name},
};

pub fn shown(model: &Model) -> bool {
    model.view == View::Graph
}

pub fn graph(model: &Model) -> Option<Graph> {
    model.active_job().map(from_job)
}

pub fn selected(model: &Model) -> Option<SharedString> {
    let (job, node) = model.selected.as_ref()?;
    (Some(*job) == model.active).then(|| text(node.as_str()))
}

pub fn select(model: &mut Model, step: &str, open: bool) {
    let Some((job, node)) = model.active.zip(NodeId::try_from(step).ok()) else { return };
    match open {
        true => model.open_node((job, node), Tab::Summary),
        false => model.select((job, node)),
    }
}

fn text(s: &str) -> SharedString {
    s.to_owned().into()
}

fn from_job(job: &Job) -> Graph {
    let link = |e: &stardust_core::EdgeSpec| Link {
        from: text(e.from.as_str()),
        to: text(e.to.as_str()),
        label: text(&e.label),
    };
    Graph {
        id: job.id.to_string().into(),
        steps: job.nodes.iter().map(step).collect(),
        links: job.spec.edges.iter().map(link).collect(),
    }
}

fn state(node: &Node) -> State {
    match node.status {
        NodeStatus::Queued => State::Pending,
        NodeStatus::Running => State::Working,
        NodeStatus::Checkpoint => State::Waiting,
        NodeStatus::Verified => State::Done,
        NodeStatus::Failed if !node.questions.is_empty() => State::Waiting,
        NodeStatus::Failed if stopped(node) => State::Stopped,
        NodeStatus::Failed => State::Failed,
    }
}

fn step(node: &Node) -> Step {
    let state = state(node);
    let note = match (state, node.questions.first()) {
        (State::Waiting, Some(question)) => first_line(question),
        (State::Waiting, None) => t!(job_view.decide_delivery).into(),
        _ => activity(node),
    };
    let engine = match &node.spec.kind {
        NodeKind::Agent { engine, .. } => engine_label(engine),
        NodeKind::Command { .. } => t!(job_view.command).into(),
        NodeKind::Gate => String::new(),
    };
    Step {
        id: text(node.spec.id.as_str()),
        parent: None,
        name: phase_name(node).into(),
        icon: role_icon(node.spec.role),
        state,
        label: node_label(node).into(),
        engine: engine.into(),
        note: note.into(),
        waits: node.spec.kind == NodeKind::Gate,
        diff: node.diff,
        attempt: node.attempt,
        tries: tries(node, state),
    }
}

fn tries(node: &Node, state: State) -> Vec<Try> {
    let Some(from) = node.started_at.filter(|_| state != State::Pending) else { return vec![] };
    let to = node.ended_at.filter(|_| state != State::Working);
    let rounds = rounds(node);
    if !rounds.is_empty() {
        return rounds;
    }
    let name = match node.attempt {
        0 | 1 => phase_name(node),
        n => format!("{} · {}", phase_name(node), t!(graph.attempt, n = n)),
    };
    vec![Try { name: name.into(), from, to, state }]
}

fn rounds(node: &Node) -> Vec<Try> {
    if !matches!(node.spec.kind, NodeKind::Command { fix: Some(_), .. }) {
        return vec![];
    }
    let id = node.spec.id.as_str();
    let (mut runs, mut fixes) = (0, 0);
    let round = |step: &ToolStep| {
        let rest = step.id.strip_prefix(id)?;
        let name = if rest.starts_with(':') {
            runs += 1;
            t!(graph.attempt, n = runs)
        } else if rest.starts_with('/') && !rest.contains(':') {
            fixes += 1;
            t!(graph.fix, n = fixes)
        } else {
            return None;
        };
        let state = match step.call.failed() {
            None => State::Working,
            Some(false) => State::Done,
            Some(true) => State::Failed,
        };
        let to = step.call.ended.map(|end| end.at.or(node.ended_at));
        let to = to.or_else(|| (node.status != NodeStatus::Running).then_some(node.ended_at));
        Some(Try { name: name.into(), from: step.call.started_at?, to: to.flatten(), state })
    };
    let found: Vec<Try> = node.steps.iter().filter_map(round).collect();
    if found.len() > 1 { found } else { vec![] }
}

#[cfg(test)]
mod tests {
    use stardust_core::{
        Backend, DeliveryKind, Engines, FixLoop, JobId, JobSpec, ToolCall, ToolEnd, Workflow,
    };

    use super::*;

    fn job() -> Job {
        let spec = JobSpec {
            name: "x".into(),
            repo: "/r".into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: DeliveryKind::Merge,
            workflow: Workflow::standard("a", "b", &Engines::recommended()),
        };
        Job::new(JobId(4), spec, 0).unwrap()
    }

    #[test]
    fn a_job_becomes_a_graph_without_losing_steps_or_links() {
        let mut job = job();
        let first = job.nodes[0].spec.id.clone();
        job.start(&first, 10).unwrap();
        let graph = from_job(&job);
        assert_eq!((graph.steps.len(), graph.links.len()), (job.nodes.len(), job.spec.edges.len()));
        assert!(graph.links.iter().all(|l| graph.index(&l.from).zip(graph.index(&l.to)).is_some()));
        assert!(graph.steps[0].state == State::Working && graph.steps[0].took(25) == Some(15));
        assert_eq!((graph.steps[1].state, graph.steps[1].took(25)), (State::Pending, None));
    }

    #[test]
    fn each_round_of_a_command_and_each_fix_keeps_its_time() {
        let mut job = job();
        let node = job.nodes.iter_mut().find(|n| n.spec.id.as_str() == "gate").unwrap();
        let engine = stardust_core::Engine::new(Backend::Codex, None);
        let fix = Some(FixLoop { max_attempts: 3, engine });
        node.spec.kind = NodeKind::Command { run: "b".into(), fix };
        (node.status, node.started_at) = (NodeStatus::Running, Some(100));
        let step = |id: &str, from: u64, end: Option<(u64, bool)>| ToolStep {
            id: id.into(),
            call: ToolCall {
                started_at: Some(from),
                ended: end.map(|(at, failed)| ToolEnd { at: Some(at), failed }),
                ..Default::default()
            },
        };
        node.steps = vec![
            step("gate:0", 100, Some((150, true))),
            step("gate/1/1", 150, Some((300, false))),
            step("gate/1/1:0", 160, Some((170, false))),
            step("gate:1", 300, None),
        ];
        let tries = tries(node, State::Working);
        let times: Vec<_> = tries.iter().map(|t| (t.from, t.to, t.state)).collect();
        let expected = [
            (100, Some(150), State::Failed),
            (150, Some(300), State::Done),
            (300, None, State::Working),
        ];
        assert_eq!(times, expected);
    }
}
