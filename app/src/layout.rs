use std::collections::{HashMap, HashSet};

use gpui::SharedString;

use crate::{
    graph::Graph,
    route::{Rect, Spot},
};

pub const NODE_W: f32 = crate::theme::LAYOUT_WORKFLOW_NODE_WIDTH_PX;
pub const SLOT_H: f32 = 96.;
pub const CARD_H: f32 = 44.;
pub const GAP_X: f32 = 72.;
pub const MARGIN: f32 = 24.;
pub const CHIP_W: f32 = 168.;
pub const CHIP_H: f32 = 28.;
pub const CHIPS: usize = 5;
const CHIP_GAP: f32 = 6.;
const GAP_Y: f32 = 20.;
const GAP_BAND: f32 = 40.;
const TALLEST: usize = 5;
const INDENT: f32 = 12.;

pub fn columns(width: f32) -> usize {
    (((width - 2. * MARGIN + GAP_X) / (NODE_W + GAP_X)) as usize).max(1)
}

pub fn levels(steps: usize, links: &[(usize, usize)]) -> (Vec<usize>, Vec<bool>) {
    let mut back = vec![false; links.len()];
    let mut seen = vec![0u8; steps];
    let leaving = |of: usize| links.iter().enumerate().filter(move |(_, l)| l.0 == of);
    let entered: HashSet<usize> = links.iter().filter(|l| l.0 != l.1).map(|l| l.1).collect();
    let (first, rest): (Vec<_>, Vec<_>) = (0..steps).partition(|ix| !entered.contains(ix));
    for root in first.into_iter().chain(rest) {
        if seen[root] != 0 {
            continue;
        }
        seen[root] = 1;
        let mut stack = vec![(root, leaving(root).collect::<Vec<_>>().into_iter())];
        while let Some((at, next)) = stack.last_mut() {
            match next.next() {
                Some((link, &(_, to))) if seen[to] == 1 => back[link] = true,
                Some((_, &(_, to))) if seen[to] == 0 => {
                    seen[to] = 1;
                    stack.push((to, leaving(to).collect::<Vec<_>>().into_iter()));
                }
                Some(_) => {}
                None => {
                    seen[*at] = 2;
                    stack.pop();
                }
            }
        }
    }
    let mut level = vec![0; steps];
    loop {
        let mut changed = false;
        for (&(a, b), _) in links.iter().zip(&back).filter(|(_, back)| !**back) {
            if level[b] <= level[a] {
                level[b] = level[a] + 1;
                changed = true;
            }
        }
        if !changed {
            return (level, back);
        }
    }
}

pub fn layout(tall: &[f32], links: &[(usize, usize)], columns: usize) -> Vec<Spot> {
    let steps = tall.len();
    let (level, back) = levels(steps, links);
    let mut row = vec![0.; steps];
    let mut lines: Vec<Vec<usize>> = vec![];
    for l in 0..level.iter().max().map_or(0, |l| l + 1) {
        let weight = |step: usize| {
            let from = links.iter().zip(&back).filter(|(l, back)| l.1 == step && !**back);
            let rows: Vec<f32> = from.map(|(l, _)| row[l.0]).collect();
            rows.iter().sum::<f32>() / rows.len().max(1) as f32
        };
        let here = (0..steps).filter(|&s| level[s] == l);
        let mut order: Vec<(f32, usize)> = here.map(|s| (weight(s), s)).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for part in order.chunks(TALLEST) {
            for (ix, (_, step)) in part.iter().enumerate() {
                row[*step] = ix as f32 - (part.len() - 1) as f32 / 2.;
            }
            lines.push(part.iter().map(|(_, step)| *step).collect());
        }
    }
    let span = |line: &Vec<usize>| {
        let steps: f32 = line.iter().map(|step| tall[*step]).sum();
        steps + line.len().saturating_sub(1) as f32 * GAP_Y
    };
    let mut at = vec![(0., 0.); steps];
    let mut top = MARGIN;
    for band in lines.chunks(columns.max(1)) {
        let height = band.iter().map(span).fold(0., f32::max);
        for (column, line) in band.iter().enumerate() {
            let mut above = top + (height - span(line)) / 2.;
            for step in line {
                at[*step] = (MARGIN + column as f32 * (NODE_W + GAP_X), above);
                above += tall[*step] + GAP_Y;
            }
        }
        top += height + GAP_BAND;
    }
    at
}

pub fn slot(at: Spot, h: f32) -> Rect {
    Rect { x: at.0, y: at.1, w: NODE_W, h }
}

#[derive(Default)]
pub struct Places {
    columns: usize,
    at: HashMap<SharedString, Spot>,
    moved: HashMap<SharedString, Spot>,
    tall: HashMap<SharedString, f32>,
}

impl Places {
    pub fn arrange(
        &mut self,
        graph: &Graph,
        tall: impl Fn(usize) -> f32,
        columns: usize,
        height: f32,
    ) {
        let main: Vec<usize> = graph.main().collect();
        let sizes: Vec<f32> = main.iter().map(|&ix| tall(ix)).collect();
        let mut anchor = None;
        if self.columns != columns {
            (self.columns, self.at) = (columns, HashMap::new());
        }
        let ids = main.iter().map(|&ix| &graph.steps[ix].id);
        let tall: HashMap<_, _> = ids.cloned().zip(sizes.iter().copied()).collect();
        if tall.iter().any(|(id, new)| self.tall.get(id).is_some_and(|old| old != new)) {
            let first = main.first().map(|&ix| &graph.steps[ix].id);
            anchor = first.and_then(|id| self.at.get(id)).copied();
            self.at.clear();
        }
        self.tall = tall;
        if main.iter().all(|&ix| self.at.contains_key(&graph.steps[ix].id)) {
            return;
        }
        let row: HashMap<&str, usize> =
            main.iter().enumerate().map(|(row, &ix)| (&*graph.steps[ix].id, row)).collect();
        let links = graph.links.iter();
        let links: Vec<_> =
            links.filter_map(|l| Some((*row.get(&*l.from)?, *row.get(&*l.to)?))).collect();
        let fresh = layout(&sizes, &links, columns);
        let ids = main.iter().map(|&ix| &graph.steps[ix].id);
        let known = ids.clone().zip(&fresh).find_map(|(id, new)| Some((self.at.get(id)?, new)));
        let grown = anchor.zip(fresh.first()).map(|(old, new)| (0., (old.1 - new.1).max(0.)));
        let (dx, dy) = match known {
            _ if grown.is_some() => grown.unwrap_or_default(),
            Some((old, new)) => (old.0 - new.0, old.1 - new.1),
            None => {
                let ends = fresh.iter().zip(&sizes).map(|(at, tall)| at.1 + tall + MARGIN);
                let bottom = ends.fold(0., f32::max);
                (0., ((height - bottom) / 2.).max(0.).round())
            }
        };
        let mut taken: Vec<Rect> = ids.clone().filter_map(|id| self.slot(id)).collect();
        for ((id, ideal), tall) in ids.zip(&fresh).zip(sizes) {
            if self.at.contains_key(id) {
                continue;
            }
            let at = ((ideal.0 + dx).max(MARGIN), (ideal.1 + dy).max(MARGIN));
            let mut place = slot(at, tall);
            while let Some(hit) = taken.iter().find(|r| r.meets(&place)) {
                place.y = hit.bottom() + GAP_Y;
            }
            taken.push(place);
            self.at.insert(id.clone(), (place.x, place.y));
        }
    }

    pub fn slot(&self, id: &SharedString) -> Option<Rect> {
        Some(slot(self.spot(id)?, self.tall.get(id).copied().unwrap_or(SLOT_H)))
    }

    fn spot(&self, id: &SharedString) -> Option<Spot> {
        self.moved.get(id).or_else(|| self.at.get(id)).copied()
    }

    pub fn put(&mut self, id: SharedString, at: Spot) {
        self.moved.insert(id, at);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Beside,
    Folded,
    Over,
}

pub fn chips(agent: Rect, depths: &[usize], slots: &[Rect], width: f32, open: bool) -> Chips {
    let rows = depths.len();
    let shown = if open || rows <= CHIPS { rows } else { CHIPS - 1 };
    let lines = shown + usize::from(rows > CHIPS);
    let tall = |lines: usize| lines as f32 * (CHIP_H + CHIP_GAP) - CHIP_GAP;
    let (x, middle) = (agent.right() + GAP_X * 0.6, agent.middle().1);
    let beside = |lines: usize| {
        let y = (middle - tall(lines) / 2.).max(MARGIN);
        Rect { x, y, w: CHIP_W, h: tall(lines) }
    };
    let free = |rect: &Rect| {
        rect.right() <= width && !slots.iter().any(|s| s.meets(&rect.grown(CHIP_GAP)))
    };
    let whole = beside(lines);
    if free(&whole) {
        return Chips { side: Side::Beside, rect: whole, shown };
    }
    let rect = Rect { x: agent.x + 20., y: agent.bottom() - 8., w: NODE_W - 40., h: CHIP_H };
    match open {
        false => Chips { side: Side::Folded, rect, shown: 0 },
        true => Chips { side: Side::Over, rect: Rect { h: tall(rows + 1), ..rect }, shown: rows },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chips {
    pub side: Side,
    pub rect: Rect,
    pub shown: usize,
}

impl Chips {
    pub fn row(&self, line: usize, depth: usize) -> Rect {
        let indent = INDENT * depth.min(3) as f32;
        let y = self.rect.y + line as f32 * (CHIP_H + CHIP_GAP);
        Rect { x: self.rect.x + indent, y, w: self.rect.w - indent, h: CHIP_H }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{State::*, sample};

    fn apart(spots: &[Spot]) {
        for (ix, a) in spots.iter().enumerate() {
            assert!(a.0 >= MARGIN && a.1 >= MARGIN);
            assert!(
                !spots[ix + 1..].iter().any(|b| slot(*a, SLOT_H).meets(&slot(*b, SLOT_H))),
                "{spots:?}"
            );
        }
    }

    #[test]
    fn columns_follow_the_longest_path() {
        let links = [(1, 2), (1, 3), (2, 4), (3, 4), (4, 0), (1, 0)];
        let at = layout(&[SLOT_H; 5], &links, 9);
        apart(&at);
        assert!(at[1].0 < at[2].0 && at[2].0 == at[3].0);
        assert!(at[3].0 < at[4].0 && at[4].0 < at[0].0);
    }

    #[test]
    fn a_narrow_window_folds_the_graph_into_bands() {
        let links: Vec<_> = (1..6).map(|i| (i - 1, i)).collect();
        let at = layout(&[SLOT_H; 6], &links, 3);
        apart(&at);
        assert!(at[0].1 == at[2].1 && at[3].1 > at[2].1 && at[3].0 == at[0].0);
        let at = layout(&[SLOT_H; 6], &links, 1);
        apart(&at);
        assert!(at.iter().all(|p| p.0 == MARGIN));
        assert_eq!([columns(100.), columns(600.), columns(1140.)], [1, 1, 3]);
    }

    #[test]
    fn order_follows_predecessors_and_wide_levels_are_split() {
        let at = layout(&[SLOT_H; 4], &[(0, 3), (1, 2)], 9);
        assert!(at[3].1 < at[2].1, "el 3 cuelga del 0, que está arriba");
        let links: Vec<_> = (1..64).map(|i| (0, i)).collect();
        let at = layout(&[SLOT_H; 64], &links, 3);
        apart(&at);
        assert_eq!(layout(&[SLOT_H; 0], &[], 3), []);
    }

    #[test]
    fn a_loop_does_not_push_its_steps_away() {
        let (level, back) = levels(3, &[(0, 1), (1, 2), (2, 1), (1, 1)]);
        assert_eq!((level, back), (vec![0, 1, 2], vec![false, false, true, true]));
        let (level, back) = levels(2, &[(0, 1), (1, 0)]);
        assert_eq!((level, back), (vec![0, 1], vec![false, true]));
    }

    #[test]
    fn new_steps_leave_the_others_where_they_were() {
        let steps = [("a", Done, None), ("b", Working, None), ("c", Pending, None)];
        let mut places = Places::default();
        places.arrange(&sample(&steps[..2], &[("a", "b")]), |_| SLOT_H, 3, 700.);
        places.put("a".into(), (400., 90.));
        let before = ["a", "b"].map(|id| places.spot(&id.into()));
        let grown = sample(&steps, &[("a", "b"), ("a", "c")]);
        places.arrange(&grown, |_| SLOT_H, 3, 700.);
        assert_eq!(["a", "b"].map(|id| places.spot(&id.into())), before);
        apart(&["a", "b", "c"].map(|id| places.spot(&id.into()).unwrap()));
        places.arrange(&grown, |_| SLOT_H, 1, 700.);
        assert_eq!(places.spot(&"a".into()), before[0], "lo colocado a mano se respeta");
    }

    #[test]
    fn a_step_that_asks_grows_without_covering_the_others_or_moving_the_first() {
        let steps = [("a", Done, None), ("b", Waiting, None), ("c", Working, None)];
        let graph = sample(&steps, &[("a", "b"), ("a", "c")]);
        let mut places = Places::default();
        places.arrange(&graph, |_| SLOT_H, 3, 700.);
        let before = places.spot(&"a".into());
        let asks = |ix| if ix == 1 { 300. } else { SLOT_H };
        places.arrange(&graph, asks, 3, 700.);
        let [a, b, c] = ["a", "b", "c"].map(|id| places.slot(&id.into()).unwrap());
        assert_eq!((Some((a.x, a.y)), b.h, c.h), (before, 300., SLOT_H));
        assert!(!b.meets(&c) && b.y >= MARGIN && c.y >= MARGIN);
    }

    #[test]
    fn subagents_take_free_room_or_fold_without_moving_anything() {
        let agent = slot((MARGIN, 300.), SLOT_H);
        let next = slot((MARGIN + NODE_W + GAP_X, 300.), SLOT_H);
        let free = chips(agent, &[0, 0, 1], &[agent], 900., false);
        assert_eq!((free.side, free.shown), (Side::Beside, 3));
        assert!(free.row(2, 1).x > free.row(1, 0).x && free.row(2, 1).right() == free.rect.right());
        let many = chips(agent, &[0; 9], &[agent], 900., false);
        assert_eq!((many.side, many.shown), (Side::Beside, CHIPS - 1));
        assert_eq!(chips(agent, &[0; 9], &[agent], 900., true).shown, 9);
        let tight = chips(agent, &[0; 3], &[agent, next], 900., false);
        assert_eq!((tight.side, tight.shown), (Side::Folded, 0));
        assert!(!tight.rect.meets(&slot((MARGIN, 300. + SLOT_H + GAP_BAND), SLOT_H)));
        assert_eq!(chips(agent, &[0; 3], &[agent, next], 900., true).side, Side::Over);
        assert_eq!(chips(agent, &[0; 3], &[agent], 400., false).side, Side::Folded);
    }
}
