use stardust_core::{
    DiffStat,
    run::{self, Ask, Outcome, Run, RunId, Status, StepKind},
};
use stardust_texts::t;

use super::text;
use crate::{
    graph::{Graph, Link, Mark, State, Step, Try},
    text::{LINE_CHARS, clean},
    ui::external::status_label,
};

pub fn graph(run: &Run) -> Graph {
    let link = |link: &run::Link| Link {
        from: text(link.from.as_str()),
        to: text(link.to.as_str()),
        label: clean(&link.label, LINE_CHARS).into(),
    };
    Graph {
        id: RunId::to_string(&run.id()).into(),
        steps: run.steps().iter().map(step).collect(),
        links: run.links().iter().map(link).collect(),
        batches: vec![],
        compact: false,
    }
}

fn state(status: Status) -> State {
    match status {
        Status::Pending => State::Pending,
        Status::Working => State::Working,
        Status::Waiting => State::Waiting,
        Status::Ended(Outcome::Done) => State::Done,
        Status::Ended(Outcome::Stopped | Outcome::Skipped) => State::Stopped,
        Status::Ended(Outcome::Failed | Outcome::Limit) => State::Failed,
    }
}

fn step(step: &run::Step) -> Step {
    let name = clean(&step.info.name, LINE_CHARS);
    let label = status_label(step.status());
    let tries = step.attempts.iter().filter_map(|attempt| {
        let to = attempt.ended.as_ref().map(|end| end.at);
        let (name, state) = (name.clone().into(), state(attempt.status()));
        Some(Try { name, from: attempt.started_at?, to, state, cost: None })
    });
    Step {
        id: text(step.info.id.as_str()),
        parent: step.info.parent.as_ref().map(|parent| text(parent.step.as_str())),
        name: name.clone().into(),
        mark: Mark::Icon(icon(step.info.kind)),
        state: state(step.status()),
        label: label.into(),
        engine: "".into(),
        note: note(step).into(),
        waits: step.info.kind == StepKind::Gate,
        asks: None,
        diff: DiffStat::default(),
        attempt: step.current().map_or(0, |now| now.number),
        tries: tries.collect(),
        folds: false,
    }
}

fn note(step: &run::Step) -> String {
    let mut open = step.current().into_iter().flat_map(|now| &now.needs).filter(|n| !n.settled);
    match open.next().map(|need| &need.ask) {
        Some(Ask::Questions { questions }) => clean(&questions.join(" "), LINE_CHARS),
        Some(Ask::Approve { .. } | Ask::Permission { .. }) => t!(external.approval).into(),
        None => status_label(step.status()).into(),
    }
}

fn icon(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Agent => "star",
        StepKind::Command => "terminal",
        StepKind::Gate => "check",
    }
}
