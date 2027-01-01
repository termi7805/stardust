use std::collections::BTreeMap;

use stardust_core::{
    Attachment, Backend, Delivery, DeliveryKind, DiffStat, EdgeSpec, Engine, Failure, FixLoop, Job,
    JobId, JobSpec, NodeId, NodeKind, NodeSpec, Notice, Origin, Problem, Role, SessionId, Spent,
    ToolCall, ToolEnd, ToolKind, Workflow, Worktree, WorktreeId, WorktreeStatus,
    run::{Content, Outcome, Transcript, Write},
};

use super::{Record, Segment};
use crate::chat::SessionRecord;

const COST: f64 = 0.375;

fn call(kind: ToolKind, detail: &str, at: u64) -> ToolCall {
    ToolCall {
        kind,
        tool: "Bash".into(),
        detail: detail.into(),
        started_at: Some(at),
        ..ToolCall::default()
    }
}

fn spec() -> JobSpec {
    let node = |id: &str, role, kind| NodeSpec {
        id: id.try_into().unwrap(),
        name: format!("Fase «{id}»"),
        role,
        kind,
        needs_findings: None,
    };
    let edge = |from: &str, to: &str| EdgeSpec {
        from: from.try_into().unwrap(),
        to: to.try_into().unwrap(),
        label: "sigue".into(),
    };
    let agent =
        NodeKind::Agent { prompt: "haz algo".into(), engine: Engine::default(), may_ask: true };
    let fix = Some(FixLoop { max_attempts: 2, engine: Engine::default() });
    JobSpec {
        name: "Demo «ñ»".into(),
        repo: if cfg!(windows) { "C:/r" } else { "/r" }.into(),
        base_branch: "main".into(),
        task: "Arregla".into(),
        delivery: DeliveryKind::PullRequest,
        permission_mode: None,
        workflow: Workflow {
            name: "Prueba".into(),
            nodes: vec![
                node("work", Role::Backend, agent),
                node("check", Role::Verifier, NodeKind::Command { run: "true".into(), fix }),
                node("gate", Role::Gate, NodeKind::Gate),
            ],
            edges: vec![edge("work", "check"), edge("check", "gate")],
        },
    }
}

fn worked(job: &mut Job, node: &NodeId, tools: u64, now: u64) {
    let attempt = job.start(node, now).unwrap();
    let node = job.running_mut(node, attempt).unwrap();
    node.model = Some("opus-5".into());
    node.log_lines = tools;
    node.spent = Spent { tokens: Some(tools * 7), cost_usd: Some(COST * (now + 1) as f64) };
    for n in 0..tools {
        let kind = if n % 50 == 3 { ToolKind::Subagent } else { ToolKind::Run };
        let id = format!("{}:{n}", node.spec.id);
        node.begin(id.clone(), call(kind, "ls «ñ» \u{1f980}\n\u{1}", now + n));
        if !n.is_multiple_of(9) {
            node.end(&id, ToolEnd::new(Some(now + n + 1), n.is_multiple_of(5)));
        }
    }
}

fn finished(job: &mut Job, node: &NodeId, tools: u64, now: u64) {
    worked(job, node, tools, now);
    let attempt = job.node(node).unwrap().attempt;
    let diff = DiffStat { files: 3, added: 4, removed: 5 };
    job.finish(node, attempt, "c".repeat(40), diff, "Hecho «así»".into(), now + 900).unwrap();
}

pub fn workflow(id: u32) -> Record {
    let mut job = Job::new(JobId(id), spec(), u64::from(id)).unwrap();
    let nodes: Vec<_> = job.nodes.iter().map(|node| node.spec.id.clone()).collect();
    let now = 1000 * u64::from(id);
    let (first, last) = (&nodes[0], nodes.last().unwrap());
    match id % 7 {
        1 => {}
        2 => {
            for failure in [Problem::Stopped.into(), Failure::other("sin red")] {
                worked(&mut job, first, 5, now);
                let attempt = job.node(first).unwrap().attempt;
                job.fail(first, attempt, failure, now + 9).unwrap();
                job.retry(first).unwrap();
            }
            worked(&mut job, first, 320, now + 50);
        }
        3 => {
            worked(&mut job, first, 12, now);
            job.ask(first, 1, vec!["¿A o B?".into(), "¿Y C?".into()], now + 20).unwrap();
        }
        kind => {
            nodes.iter().for_each(|node| finished(&mut job, node, 6, now));
            match kind {
                4 => {}
                5 => job.reject(last, "falta un test".into(), now + 999).unwrap(),
                _ => job.approve(last, now + 999).unwrap(),
            }
        }
    }
    job.nodes[0].directives.push("con cuidado".into());
    let segment = |title: Option<&str>| Segment {
        title: title.map(Into::into),
        path: format!("/logs/wf{id}.log").into(),
        lines: 7,
    };
    Record {
        resumed: BTreeMap::new(),
        job,
        base: (id % 7 != 1).then(|| "b".repeat(40)),
        node_bases: BTreeMap::from([(first.clone(), "a".repeat(40))]),
        logs: BTreeMap::from([(first.clone(), vec![segment(None), segment(Some("otra"))])]),
        asked: BTreeMap::from([(first.clone(), vec![vec!["¿Antes?".into()]])]),
        discarding: id % 11 == 5,
        delivered: (id % 7 == 6).then(|| "https://x/pull/1".into()),
    }
}

type Say<'a> = &'a dyn Fn(&Transcript) -> Vec<Write>;

fn converse(turns: u32, size: usize, mut put: impl FnMut(Say)) {
    let file = Attachment { name: "foto ñ.png".into(), path: "/a/foto.png".into(), bytes: 9 };
    for turn in 0..turns {
        let at = u64::from(turn) * 10;
        put(&|t| vec![t.starting(at)]);
        let (text, files) = (format!("pregunta {turn}\n«ñ»"), vec![file.clone()]);
        put(&|t| vec![t.adding(Content::Person { text: text.clone(), files: files.clone() })]);
        put(&|t| t.saying(&format!("respuesta {turn} \u{1f980}{}", "x".repeat(size))));
        put(&|t| vec![t.calling(&format!("toolu_{turn}"), call(ToolKind::Run, "ls", at))]);
        put(&|t| vec![t.calling("", call(ToolKind::Subagent, "revisa", at))]);
        put(&|t| vec![t.adding(Content::Note { notice: Notice::TurnStopped })]);
        let failure: Failure = Problem::AgentClosed.into();
        put(&|t| vec![t.adding(Content::Problem { failure: failure.clone() })]);
        let outcome = [Outcome::Done, Outcome::Failed, Outcome::Limit, Outcome::Stopped];
        let cost = turn.is_multiple_of(2).then(|| COST * f64::from(turn + 3));
        if turn + 1 < turns || turns.is_multiple_of(2) {
            put(&|t| t.finishing(outcome[turn as usize % 4], cost, at + 5).into_iter().collect());
        }
    }
}

pub fn talk(turns: u32, size: usize) -> Transcript {
    let mut talk = Transcript::default();
    converse(turns, size, |say| {
        say(&talk).into_iter().for_each(|write| assert!(talk.write(write).unwrap()));
    });
    talk
}

pub fn session(id: u32, turns: u32, size: usize) -> SessionRecord {
    let engine = Engine::new(Backend::Claude, Some("opus"));
    let title = format!("Sesión «{id}» \u{1f980}");
    let worktree = WorktreeId(id % 3 + 1);
    let mut record = SessionRecord::new(SessionId(id), title, worktree, engine, u64::from(id));
    record.start(u64::from(id) + 1);
    converse(turns, size, |say| {
        for write in say(record.transcript()) {
            record.write(write);
        }
    });
    for _ in 0..turns {
        record.spend(Spent { tokens: Some(9), cost_usd: Some(COST) });
    }
    record.runs_on("opus-5".into());
    record.follow_subagents(3);
    record.archive(id.is_multiple_of(4) && record.idle().is_ok());
    record.resume = id.is_multiple_of(2).then(|| format!("id-{id}"));
    record.accepted = id.is_multiple_of(3).then(Engine::default);
    record
}

pub fn worktrees() -> Vec<Worktree> {
    let one = |id: u32| {
        let origin = Origin {
            repo: "/r".into(),
            path: format!("/datos/worktrees/wt-{id}").into(),
            branch: format!("stardust/wt-{id}"),
            base_branch: "main".into(),
            base: "b".into(),
        };
        let mut worktree = Worktree::new(WorktreeId(id), origin, u64::from(id));
        worktree.status = WorktreeStatus::Free;
        let what = format!("https://x/pull/{id}");
        let kind = DeliveryKind::PullRequest;
        worktree.deliveries.push(Delivery::new(kind, "c".into(), what, Some("yo".into()), 5));
        worktree
    };
    (1..=3).map(one).collect()
}
