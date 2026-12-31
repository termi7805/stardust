use stardust_core::{
    DiffStat,
    watch::{Execution, Group, State as Phase, Subagent},
};
use stardust_texts::t;

use crate::{
    graph::{Batch, Graph, Mark, State, Step, Try},
    model::{Model, hour, short_branch, watched_name, watched_title},
    text::{NAME_CHARS, clean, model_label},
    ui::watched::{state_label, subagent_name},
};

const MANY: usize = 12;
const WIDE: usize = 6;
const FEW: usize = 3;
const FOLD: &str = "fold/";

pub fn graph(group: &Group, unfolded: impl Fn(u32) -> bool) -> Graph {
    let all = group.batches();
    let many = group.runs.len() > MANY;
    let compact = many || all.iter().any(|batch| batch.len() > WIDE);
    let mut graph = Graph {
        id: format!("watched-{}", group.id).into(),
        steps: vec![],
        links: vec![],
        batches: vec![],
        compact,
    };
    for batch in all {
        let runs: Vec<&Execution> = batch.iter().map(|&ix| &group.runs[ix]).collect();
        let first = runs[0];
        let done: Vec<_> = runs.iter().copied().filter(|run| run.state == Phase::Done).collect();
        let folds = many && done.len() > FEW;
        let open = unfolded(first.id);
        let mut steps = vec![];
        for run in &runs {
            if folds && !open && run.state == Phase::Done {
                continue;
            }
            steps.push(graph.steps.len());
            graph.steps.push(step(run, compact));
            graph.steps.extend(run.subagents.iter().map(|sub| subagent(run, sub)));
        }
        if folds {
            steps.push(graph.steps.len());
            graph.steps.push(fold(first.id, &done, open));
        }
        let time = hour(first.started_at);
        let title = match runs.len() {
            1 => time,
            n => t!(watched.batch, time = time, n = n),
        };
        graph.batches.push(Batch { title: title.into(), steps });
    }
    graph
}

pub fn select(model: &mut Model, step: &str) {
    if let Some(batch) = step.strip_prefix(FOLD).and_then(|batch| batch.parse().ok()) {
        return model.fold_watched(batch);
    }
    let run = step.split('/').next().and_then(|run| run.parse().ok());
    if let Some(run) = run {
        model.choose_watched(Some(run));
    }
}

fn state(state: Phase) -> State {
    match state {
        Phase::Working => State::Working,
        Phase::Waiting => State::Waiting,
        Phase::Done => State::Done,
        Phase::Failed => State::Failed,
        Phase::Cut => State::Stopped,
    }
}

fn tried(run: &Execution) -> Try {
    Try {
        name: watched_title(run).into(),
        from: run.started_at,
        to: run.ended_at,
        state: state(run.state),
        cost: None,
    }
}

fn blank(id: String, name: String, mark: Mark, state: State) -> Step {
    Step {
        id: id.into(),
        parent: None,
        name: name.into(),
        mark,
        state,
        label: "".into(),
        engine: "".into(),
        note: "".into(),
        waits: false,
        asks: None,
        diff: DiffStat::default(),
        attempt: 1,
        tries: vec![],
        folds: false,
    }
}

fn step(run: &Execution, compact: bool) -> Step {
    let name = if compact { watched_title(run) } else { watched_name(run) };
    Step {
        label: state_label(run.state).into(),
        engine: run.model.as_deref().map(model_label).unwrap_or_default().into(),
        note: match &run.branch {
            Some(branch) => clean(branch, NAME_CHARS),
            None => short_branch(run),
        }
        .into(),
        tries: vec![tried(run)],
        ..blank(run.id.to_string(), name, Mark::Logo(run.backend), state(run.state))
    }
}

fn subagent(run: &Execution, subagent: &Subagent) -> Step {
    let state = if subagent.ended_at.is_some() { State::Done } else { State::Working };
    let name = subagent_name(subagent, NAME_CHARS);
    let (from, to) = (subagent.started_at, subagent.ended_at);
    Step {
        parent: Some(run.id.to_string().into()),
        tries: vec![Try { name: name.clone().into(), from, to, state, cost: None }],
        ..blank(format!("{}/{}", run.id, subagent.id), name, Mark::Logo(run.backend), state)
    }
}

fn fold(batch: u32, done: &[&Execution], open: bool) -> Step {
    let name = match open {
        true => t!(watched.fold).to_owned(),
        false => t!(watched.finished_more, n = done.len()),
    };
    let tries = if open { vec![] } else { done.iter().map(|run| tried(run)).collect() };
    Step {
        folds: true,
        tries,
        ..blank(format!("{FOLD}{batch}"), name, Mark::Icon("check"), State::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::watched_sample;

    #[test]
    fn a_few_runs_are_all_in_sight_and_in_columns() {
        let graph = graph(&watched_sample(&[(1, 3), (4, 0)]), |_| false);
        assert!(!graph.compact && graph.links.is_empty());
        let sizes: Vec<_> = graph.batches.iter().map(|batch| batch.steps.len()).collect();
        assert_eq!(sizes, [4, 4]);
        assert!(graph.batches[0].title.contains('4'));
    }

    #[test]
    fn many_finished_ones_fold_but_what_matters_stays() {
        let group = watched_sample(&[(2, 22), (15, 0)]);
        let folded = graph(&group, |_| false);
        assert!(folded.compact);
        let shown = |graph: &Graph, batch: usize| graph.batches[batch].steps.len();
        assert_eq!((shown(&folded, 0), shown(&folded, 1)), (3, 15));
        let fold = &folded.steps[folded.batches[0].steps[2]];
        assert!(fold.folds && fold.name.contains("22"));
        assert_eq!(fold.tries.len(), 22, "siguen en la línea de tiempo");
        let first = group.runs[0].id;
        assert_eq!(shown(&graph(&group, |batch| batch == first), 0), 25);
    }
}
