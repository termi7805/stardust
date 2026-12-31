use gpui::SharedString;
use stardust_core::{Backend, DiffStat};

#[derive(Clone, Debug, PartialEq)]
pub struct Graph {
    pub id: SharedString,
    pub steps: Vec<Step>,
    pub links: Vec<Link>,
    pub batches: Vec<Batch>,
    pub compact: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub title: SharedString,
    pub steps: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Icon(&'static str),
    Logo(Backend),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: SharedString,
    pub parent: Option<SharedString>,
    pub name: SharedString,
    pub mark: Mark,
    pub state: State,
    pub label: SharedString,
    pub engine: SharedString,
    pub note: SharedString,
    pub waits: bool,
    pub asks: Option<Asks>,
    pub diff: DiffStat,
    pub attempt: u32,
    pub tries: Vec<Try>,
    pub folds: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Asks {
    Answer(Vec<String>),
    Approve,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Try {
    pub name: SharedString,
    pub from: u64,
    pub to: Option<u64>,
    pub state: State,
    pub cost: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: SharedString,
    pub to: SharedString,
    pub label: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Working,
    Waiting,
    Done,
    Unresolved,
    Stopped,
    Failed,
}

impl State {
    pub fn open(self) -> bool {
        matches!(self, Self::Working | Self::Waiting | Self::Unresolved | Self::Failed)
    }
}

impl Graph {
    pub fn index(&self, id: &str) -> Option<usize> {
        self.steps.iter().position(|s| s.id == id)
    }

    pub fn main(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.steps.len()).filter(|&ix| self.steps[ix].parent.is_none())
    }

    pub fn branch(&self, agent: usize) -> Vec<(usize, usize)> {
        let mut found = vec![];
        self.descend(agent, 0, &mut found);
        found
    }

    pub fn folded(&self, rows: &[(usize, usize)], shown: usize) -> Vec<(usize, usize)> {
        let mut order: Vec<usize> = (0..rows.len()).rev().collect();
        order.sort_by_key(|&row| self.steps[rows[row].0].state != State::Working);
        order.truncate(shown);
        order.sort_unstable();
        order.into_iter().map(|row| rows[row]).collect()
    }

    fn descend(&self, of: usize, depth: usize, found: &mut Vec<(usize, usize)>) {
        let id = &self.steps[of].id;
        for (ix, step) in self.steps.iter().enumerate() {
            if step.parent.as_ref() == Some(id) && ix != of && !found.iter().any(|f| f.0 == ix) {
                found.push((ix, depth));
                self.descend(ix, depth + 1, found);
            }
        }
    }
}

impl Step {
    pub fn took(&self, now: u64) -> Option<u64> {
        let took = |t: &Try| t.to.unwrap_or(now).saturating_sub(t.from);
        self.tries.iter().map(took).reduce(|a, b| a + b)
    }

    pub fn is_going(&self) -> bool {
        self.tries.iter().any(|t| t.to.is_none())
    }
}

#[cfg(test)]
pub fn sample(steps: &[(&str, State, Option<&str>)], links: &[(&str, &str)]) -> Graph {
    let text = |s: &str| SharedString::from(s.to_owned());
    let step = |&(id, state, parent): &(&str, State, Option<&str>)| Step {
        id: text(id),
        parent: parent.map(text),
        name: text(id),
        mark: Mark::Icon("tool"),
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
    };
    let link =
        |&(from, to): &(&str, &str)| Link { from: text(from), to: text(to), label: "".into() };
    Graph {
        id: "g".into(),
        steps: steps.iter().map(step).collect(),
        links: links.iter().map(link).collect(),
        batches: vec![],
        compact: false,
    }
}

#[cfg(test)]
mod tests {
    use super::{State::*, *};

    #[test]
    fn a_branch_goes_down_through_the_children_and_ends() {
        let g = sample(
            &[
                ("a", Working, None),
                ("a1", Working, Some("a")),
                ("b", Pending, None),
                ("a11", Done, Some("a1")),
                ("a2", Done, Some("a")),
                ("x", Done, Some("y")),
                ("y", Done, Some("x")),
            ],
            &[],
        );
        assert_eq!(g.branch(0), [(1, 0), (3, 1), (4, 0)]);
        assert_eq!(g.main().collect::<Vec<_>>(), [0, 2]);
        let rows = g.branch(0);
        assert_eq!(g.folded(&rows, 3), rows);
        assert_eq!(g.folded(&rows, 2), [(1, 0), (4, 0)], "el que trabaja y el último");
        assert!(g.branch(5).len() <= 2, "un ciclo de padres no se queda dando vueltas");
    }
}
