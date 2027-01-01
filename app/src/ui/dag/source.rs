use std::iter;

use gpui::SharedString;
use stardust_core::{
    DiffStat, Job, Node, NodeId, NodeKind, NodeStatus, Spent, ToolKind, ToolStep,
    run::{Id, Outcome},
};
use stardust_texts::t;

use crate::{
    graph::{Asks, Graph, Link, Mark, State, Step, Try},
    model::{Model, Tab, View, stopped},
    text::{count, first_line},
    theme::{node_icon, node_label},
    ui::phases::{STARDOME, activity, delivery, engine_label, money, phase_name},
};

mod external;
mod watched;

const REVIEWER: &str = "stardome";
const UNNAMED: &str = "Agent";

pub fn shown(model: &Model) -> bool {
    match model.view {
        View::Watched(_) => model.watched_shown().is_some_and(|group| group.session().is_none()),
        View::Workflow | View::External(_) => model.tab() == Tab::Graph,
        _ => false,
    }
}

pub fn graph(model: &Model) -> Option<Graph> {
    if let Some((_, run)) = model.external_shown() {
        return Some(external::graph(run));
    }
    if let Some(group) = model.watched_shown() {
        return Some(watched::graph(group, |batch| model.watched_unfolded(group.id, batch)));
    }
    let job = model.active_job()?;
    let (mut graph, can) = (from_job(job), model.can(job.id));
    for step in &mut graph.steps {
        if step.asks == Some(Asks::Approve) {
            let delivers = NodeId::try_from(&*step.id).is_ok_and(|id| job.delivers_on_approve(&id));
            let stuck = NodeId::try_from(&*step.id)
                .is_ok_and(|id| job.node(&id).is_ok_and(|node| node.verdict.is_some()));
            if stuck {
                continue;
            }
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
    if let View::Watched(_) = model.view {
        return model.watched_run().map(|run| run.id.to_string().into());
    }
    let (job, node) = model.selected.as_ref()?;
    (Some(*job) == model.active).then(|| text(node.as_str()))
}

pub fn select(model: &mut Model, step: &str) {
    if let View::External(_) = model.view {
        return Id::try_from(step).map_or((), |step| model.choose_external_step(step));
    }
    if let View::Watched(_) = model.view {
        return watched::select(model, step);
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
        batches: vec![],
        compact: false,
    }
}

fn state(node: &Node) -> State {
    match node.status {
        NodeStatus::Queued => State::Pending,
        NodeStatus::Running => State::Working,
        NodeStatus::Checkpoint => State::Waiting,
        NodeStatus::Verified if node.is_unresolved() => State::Unresolved,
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
        (State::Waiting, None) if node.verdict.is_none() => t!(job_view.decide_delivery).into(),
        _ => activity(node),
    };
    let engine = match &node.spec.kind {
        NodeKind::Agent { engine, .. } => engine_label(engine),
        NodeKind::Command { .. } => t!(job_view.command).into(),
        NodeKind::Security { .. } => STARDOME.into(),
        NodeKind::Gate => String::new(),
    };
    Step {
        id: text(node.spec.id.as_str()),
        parent: None,
        name: phase_name(node).into(),
        mark: Mark::Icon(node_icon(node)),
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
        folds: false,
    }
}

fn branch(node: &Node) -> impl Iterator<Item = Step> {
    let agents = node.kept.iter().filter(|step| {
        step.call.kind == ToolKind::Subagent
            && round_of(node, &step.id, &step.call.detail).is_none()
    });
    agents.filter_map(|step| {
        let now = timed(node, step, String::new())?;
        let (label, state) = match now.state {
            State::Working => (t!(phase.running), State::Working),
            State::Failed => (t!(phase.failed), State::Failed),
            State::Stopped => (t!(phase.stopped), State::Stopped),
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
            mark: Mark::Icon("subagent"),
            state,
            label: label.into(),
            engine: "".into(),
            note: "".into(),
            waits: false,
            asks: None,
            diff: DiffStat::default(),
            attempt: 1,
            tries: vec![Try { name: name.into(), ..now }],
            folds: false,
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
        cost: None,
    });
    let mut tries: Vec<_> = past.collect();
    let Some(from) = node.started_at.filter(|_| state != State::Pending) else { return tries };
    let to = node.ended_at.filter(|_| state != State::Working);
    let rounds = rounds(node);
    if rounds.is_empty() {
        let cost = cost_of(Some(node.spent));
        tries.push(Try { name: name(node.attempt).into(), from, to, state, cost });
    }
    tries.extend(rounds);
    tries
}

enum Round {
    Run,
    Check,
    Fix,
}

fn round_of(node: &Node, id: &str, detail: &str) -> Option<Round> {
    node.spec.kind.fix()?;
    let rest = id.strip_prefix(node.spec.id.as_str())?;
    match rest.starts_with(':') {
        true if node.spec.kind.is_security() && detail != REVIEWER => Some(Round::Check),
        true => Some(Round::Run),
        false => (rest.starts_with('/') && !rest.contains(':')).then_some(Round::Fix),
    }
}

fn timed(node: &Node, step: &ToolStep, name: String) -> Option<Try> {
    let state = match step.call.failed() {
        _ if step.call.stopped() => State::Stopped,
        None => State::Working,
        Some(false) => State::Done,
        Some(true) => State::Failed,
    };
    let to = step.call.ended.map(|end| end.at.or(node.ended_at));
    let to = to.or_else(|| (node.status != NodeStatus::Running).then_some(node.ended_at));
    let (from, cost) = (step.call.started_at?, cost_of(step.spent));
    Some(Try { name: name.into(), from, to: to.flatten(), state, cost })
}

fn cost_of(spent: Option<Spent>) -> Option<SharedString> {
    let Spent { tokens, cost_usd } = spent?;
    let tokens = || Some(format!("{} {}", count(tokens?), t!(run.tokens)));
    cost_usd.map(money).or_else(tokens).map(Into::into)
}

fn rounds(node: &Node) -> Vec<Try> {
    let (mut runs, mut checks, mut fixes) = (0, 0, 0);
    let round = |step: &ToolStep| {
        let mut cost = cost_of(step.spent);
        let name = match round_of(node, &step.id, &step.call.detail)? {
            Round::Check => {
                checks += 1;
                t!(attempt.check, round = checks)
            }
            Round::Run => {
                runs += 1;
                if node.spec.kind.is_security() {
                    cost = Some(t!(security.no_ai).into());
                    t!(attempt.review, round = runs)
                } else {
                    format!("{} · {runs}", phase_name(node))
                }
            }
            Round::Fix => {
                fixes += 1;
                t!(graph.fix, n = fixes)
            }
        };
        Some(Try { cost, ..timed(node, step, name)? })
    };
    let found: Vec<Try> = node.kept.iter().filter_map(round).collect();
    if found.len() > 1 || node.spec.kind.is_security() { found } else { vec![] }
}

#[cfg(test)]
mod tests {
    use stardust_core::{
        Backend, DeliveryKind, Engines, FixLoop, JobId, JobSpec, Problem, ToolCall, ToolEnd,
        Verdict, Workflow,
    };

    use super::*;

    fn job() -> Job {
        let spec = JobSpec {
            name: "x".into(),
            repo: crate::model::tests::REPO.into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: DeliveryKind::Merge,
            permission_mode: None,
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
    fn each_review_and_each_fix_of_the_security_phase_has_its_cost() {
        let mut job = job();
        job.secure(Some(2)).unwrap();
        let id = job.security().unwrap().spec.id.clone();
        let node = job.nodes.iter_mut().find(|n| n.spec.id == id).unwrap();
        let step = |id: &str, detail: &str, from: u64, cost_usd| ToolStep {
            id: format!("security{id}"),
            call: ToolCall {
                detail: detail.into(),
                started_at: Some(from),
                ended: Some(ToolEnd::new(Some(from + 10), false)),
                ..Default::default()
            },
            spent: Some(Spent { tokens: None, cost_usd }),
        };
        node.kept = vec![step(":0", REVIEWER, 0, None)];
        assert_eq!(rounds(node).len(), 1, "la única revisión también se ve");
        node.kept.push(step("/1/1", "", 10, Some(0.25)));
        node.kept.push(step(":1", "cargo test", 20, None));
        node.kept.push(step(":2", REVIEWER, 30, None));
        let rounds = rounds(node);
        let costs: Vec<_> = rounds.iter().map(|one| one.cost.as_deref()).collect();
        let free = Some(t!(security.no_ai));
        assert_eq!(costs, [free, Some("0.25 $"), None, free]);
        assert!(rounds[3].name.ends_with(" 2") && rounds[2].name.ends_with(" 1"));
    }

    #[test]
    fn a_phase_with_something_pending_is_not_a_clean_one() {
        let mut job = job();
        let node = &mut job.nodes[0];
        node.status = NodeStatus::Verified;
        node.verdict = Some(Verdict::default());
        assert_eq!((state(node), node_label(node)), (State::Done, t!(phase.verified)));
        node.verdict = Some(Verdict::failed(Problem::NoStardome.into()));
        assert_eq!((state(node), node_label(node)), (State::Unresolved, t!(phase.unresolved)));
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
                ended: end.map(|(at, failed)| ToolEnd::new(Some(at), failed)),
                ..Default::default()
            },
            spent: None,
        };
        node.kept = vec![
            step("gate:0", 100, Some((150, true))),
            step("gate/1/1", 150, Some((300, false))),
            step("gate/1/1:0", 160, Some((170, false))),
            step("gate:1", 300, None),
        ];
        let mut cut = node.clone();
        cut.kept[3].call.stop(310, Outcome::Stopped);
        assert_eq!(tries(&cut, State::Stopped)[2].state, State::Stopped, "no ha fallado");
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
            ..ToolCall::default()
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
