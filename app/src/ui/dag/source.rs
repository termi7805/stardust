use std::iter;

use gpui::SharedString;
use stardust_core::{
    DiffStat, Job, Node, NodeId, NodeKind, NodeStatus, ToolKind, ToolStep,
    run::{Id, Outcome},
};
use stardust_texts::t;

use crate::{
    graph::{Asks, Graph, Link, State, Step, Try},
    model::{Model, Tab, View, stopped},
    text::first_line,
    theme::{node_label, role_icon},
    ui::phases::{activity, delivery, engine_label, phase_name},
};

mod external;

const UNNAMED: &str = "Agent";

pub fn shown(model: &Model) -> bool {
    matches!(model.view, View::Workflow | View::External(_)) && model.tab() == Tab::Graph
}

pub fn graph(model: &Model) -> Option<Graph> {
    if let Some((_, run)) = model.external_shown() {
        return Some(external::graph(run));
    }
    let job = model.active_job()?;
    let (mut graph, can) = (from_job(job), model.can(job.id));
    for step in &mut graph.steps {
        if step.asks == Some(Asks::Approve) {
            let delivers = NodeId::try_from(&*step.id).is_ok_and(|id| job.delivers_on_approve(&id));
            step.note = match delivers {
                true => delivery(job).into(),
                false => t!(review.goes_on).into(),
            };
        }
        step.asks.take_if(|asks| match asks {
            Asks::Answer(_) => !can.answer,
            Asks::Approve => !can.approve,
        });
    }
    Some(graph)
}

pub fn selected(model: &Model) -> Option<SharedString> {
    if let View::External(_) = model.view {
        return model.external_step().map(|step| text(step.info.id.as_str()));
    }
    let (job, node) = model.selected.as_ref()?;
    (Some(*job) == model.active).then(|| text(node.as_str()))
}

pub fn select(model: &mut Model, step: &str) {
    if let View::External(_) = model.view {
        return Id::try_from(step).map_or((), |step| model.choose_external_step(step));
    }
    let top = step.split(['/', ':']).next().unwrap_or(step);
    let Some((job, node)) = model.active.zip(NodeId::try_from(top).ok()) else { return };
    let key = (job, node);
    let review = model.node(&key).is_some_and(|n| n.status == NodeStatus::Checkpoint);
    let tab = if review { Tab::Changes } else { model.aside().unwrap_or(Tab::Talk) };
    model.open_step(key, tab);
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
        steps: job
            .nodes
            .iter()
            .flat_map(|node| iter::once(step(node)).chain(branch(node)))
            .collect(),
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
        asks: match state {
            State::Waiting if node.questions.is_empty() => Some(Asks::Approve),
            State::Waiting => Some(Asks::Answer(node.questions.clone())),
            _ => None,
        },
        diff: node.diff,
        attempt: node.attempt,
        tries: tries(node, state),
    }
}

fn branch(node: &Node) -> impl Iterator<Item = Step> {
    let agents = node
        .kept
        .iter()
        .filter(|step| step.call.kind == ToolKind::Subagent && round_of(node, &step.id).is_none());
    agents.filter_map(|step| {
        let now = timed(node, step, String::new())?;
        let (label, state) = match now.state {
            State::Working => (t!(phase.running), State::Working),
            State::Failed => (t!(phase.failed), State::Failed),
            state => (t!(phase.verified), state),
        };
        let name = match &step.call.detail[..] {
            UNNAMED => t!(tool.subagent).into(),
            told => first_line(told),
        };
        Some(Step {
            id: text(&step.id),
            parent: Some(text(node.spec.id.as_str())),
            name: name.clone().into(),
            icon: "subagent",
            state,
            label: label.into(),
            engine: "".into(),
            note: "".into(),
            waits: false,
            asks: None,
            diff: DiffStat::default(),
            attempt: 1,
            tries: vec![Try { name: name.into(), ..now }],
        })
    })
}

fn tries(node: &Node, state: State) -> Vec<Try> {
    let name = |attempt| match attempt {
        0 | 1 => phase_name(node),
        n => format!("{} · {n}", phase_name(node)),
    };
    let past = node.past.iter().map(|past| Try {
        name: name(past.number).into(),
        from: past.started_at,
        to: Some(past.ended_at),
        state: match past.outcome {
            Outcome::Done => State::Done,
            Outcome::Stopped | Outcome::Skipped => State::Stopped,
            Outcome::Failed | Outcome::Limit => State::Failed,
        },
    });
    let mut tries: Vec<_> = past.collect();
    let Some(from) = node.started_at.filter(|_| state != State::Pending) else { return tries };
    let to = node.ended_at.filter(|_| state != State::Working);
    let rounds = rounds(node);
    if rounds.is_empty() {
        tries.push(Try { name: name(node.attempt).into(), from, to, state });
    }
    tries.extend(rounds);
    tries
}

enum Round {
    Run,
    Fix,
}

fn round_of(node: &Node, id: &str) -> Option<Round> {
    if !matches!(node.spec.kind, NodeKind::Command { fix: Some(_), .. }) {
        return None;
    }
    let rest = id.strip_prefix(node.spec.id.as_str())?;
    match rest.starts_with(':') {
        true => Some(Round::Run),
        false => (rest.starts_with('/') && !rest.contains(':')).then_some(Round::Fix),
    }
}

fn timed(node: &Node, step: &ToolStep, name: String) -> Option<Try> {
    let state = match step.call.failed() {
        None => State::Working,
        Some(false) => State::Done,
        Some(true) => State::Failed,
    };
    let to = step.call.ended.map(|end| end.at.or(node.ended_at));
    let to = to.or_else(|| (node.status != NodeStatus::Running).then_some(node.ended_at));
    Some(Try { name: name.into(), from: step.call.started_at?, to: to.flatten(), state })
}

fn rounds(node: &Node) -> Vec<Try> {
    let (mut runs, mut fixes) = (0, 0);
    let round = |step: &ToolStep| {
        let name = match round_of(node, &step.id)? {
            Round::Run => {
                runs += 1;
                format!("{} · {runs}", phase_name(node))
            }
            Round::Fix => {
                fixes += 1;
                t!(graph.fix, n = fixes)
            }
        };
        timed(node, step, name)
    };
    let found: Vec<Try> = node.kept.iter().filter_map(round).collect();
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
        node.kept = vec![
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
        assert!(tries[2].name.ends_with(" · 2"), "dice de qué paso es: {}", tries[2].name);
    }

    #[test]
    fn past_attempts_keep_their_time_and_subagents_are_branches() {
        let mut job = job();
        let first = job.nodes[0].spec.id.clone();
        for (from, to) in [(10, 30), (100, 140)] {
            let attempt = job.start(&first, from).unwrap();
            job.fail(&first, attempt, stardust_core::Failure::other("x"), to).unwrap();
            job.retry(&first).unwrap();
        }
        let attempt = job.start(&first, 200).unwrap();
        let node = job.running_mut(&first, attempt).unwrap();
        let call = ToolCall {
            kind: ToolKind::Subagent,
            tool: "Task".into(),
            detail: "Mirar las rutas".into(),
            started_at: Some(205),
            ended: None,
        };
        node.begin(format!("{first}:0"), call);
        let job = stardust_core::run::Outline::from(&job).job().unwrap();
        let graph = from_job(&job);
        let times: Vec<_> = graph.steps[0].tries.iter().map(|t| (t.from, t.to, t.state)).collect();
        let expected = [
            (10, Some(30), State::Failed),
            (100, Some(140), State::Failed),
            (200, None, State::Working),
        ];
        assert_eq!((times, graph.steps[0].took(210)), (expected.into(), Some(70)));
        assert_eq!(graph.branch(0), [(1, 0)]);
        assert_eq!(
            (&graph.steps[1].name[..], graph.steps[1].took(210)),
            ("Mirar las rutas", Some(5))
        );
    }
}
