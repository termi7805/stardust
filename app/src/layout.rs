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
pub const CHIP_W: f32 = 150.;
const EDGE: f32 = 16.;
pub const CHIP_H: f32 = 25.;
pub const CHIPS: usize = 4;
pub const TRUNK: f32 = 23.;
const BRANCH: f32 = 20.;
const CHIP_GAP: f32 = 4.;
const GAP_Y: f32 = 20.;
const GAP_BAND: f32 = 40.;
const TALLEST: usize = 5;
const INDENT: f32 = 12.;
const TITLES: f32 = 32.;
const COMPACT_GAP: f32 = 12.;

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
        looked: Option<usize>,
        branches: &[Rect],
    ) {
        let main: Vec<usize> = graph.main().collect();
        let sizes: Vec<f32> = main.iter().map(|&ix| tall(ix)).collect();
        let mut again = self.columns != columns;
        if again {
            (self.columns, self.at) = (columns, HashMap::new());
        }
        let ids = main.iter().map(|&ix| &graph.steps[ix].id);
        let tall: HashMap<_, _> = ids.cloned().zip(sizes.iter().copied()).collect();
        if tall.iter().any(|(id, new)| self.tall.get(id).is_some_and(|old| old != new)) {
            let looked = looked.or(main.first().copied()).map(|ix| &graph.steps[ix].id);
            self.at.retain(|id, _| looked == Some(id));
            again = true;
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
        let (_, back) = levels(sizes.len(), &links);
        let placed = |row: usize| self.at.contains_key(&graph.steps[main[row]].id);
        let between =
            |(link, back): (&(usize, usize), &bool)| !back && !placed(link.0) && placed(link.1);
        if links.iter().zip(&back).any(between) {
            let looked = looked.or(main.first().copied()).map(|ix| &graph.steps[ix].id);
            self.at.retain(|id, _| looked == Some(id));
            again = true;
        }
        let fresh = layout(&sizes, &links, columns);
        let ids = main.iter().map(|&ix| &graph.steps[ix].id);
        let known = ids.clone().zip(&fresh).find_map(|(id, new)| Some((self.at.get(id)?, new)));
        let (dx, dy) = match known {
            Some((old, new)) => (old.0 - new.0, old.1 - new.1),
            None => {
                let ends = fresh.iter().zip(&sizes).map(|(at, tall)| at.1 + tall + MARGIN);
                let bottom = ends.fold(0., f32::max);
                (0., ((height - bottom) / 2.).max(0.).round())
            }
        };
        let mut taken: Vec<Rect> = ids.clone().filter_map(|id| self.slot(id)).collect();
        taken.extend(branches.iter().filter(|_| !again));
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

    pub fn stack(&mut self, graph: &Graph, height: f32) {
        let tall = |ix: usize| match graph.compact || graph.steps[ix].folds {
            true => CARD_H,
            false => SLOT_H,
        };
        let gap = if graph.compact { COMPACT_GAP } else { GAP_Y };
        let parent = |ix: usize| {
            let id = Some(&graph.steps[ix].id);
            graph.steps.iter().any(|step| step.parent.as_ref() == id)
        };
        let below = |ix: usize| match (parent(ix), graph.compact) {
            (false, _) => 0.,
            (true, true) => CHIP_H,
            (true, false) => CHIPS as f32 * (CHIP_H + CHIP_GAP) + 3. * CHIP_GAP,
        };
        let span = |steps: &[usize]| {
            let all: f32 = steps.iter().map(|&ix| tall(ix) + below(ix)).sum();
            all + steps.len().saturating_sub(1) as f32 * gap
        };
        let spans: Vec<f32> = graph.batches.iter().map(|batch| span(&batch.steps)).collect();
        let most = spans.iter().fold(height - TITLES - 2. * MARGIN, |most, span| most.max(*span));
        (self.at, self.tall) = Default::default();
        for (column, (batch, span)) in graph.batches.iter().zip(spans).enumerate() {
            let x = MARGIN + column as f32 * (NODE_W + GAP_X);
            let mut y = (MARGIN + TITLES + (most - span) / 2.).round();
            for &ix in &batch.steps {
                let id = &graph.steps[ix].id;
                self.at.insert(id.clone(), (x, y));
                self.tall.insert(id.clone(), tall(ix));
                y += tall(ix) + below(ix) + gap;
            }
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
    Below,
    Folded,
    Over,
}

pub fn chips(slot: Rect, rows: usize, near: &[Rect], width: f32, open: bool) -> Chips {
    let shown = if open || rows <= CHIPS { rows } else { CHIPS - 1 };
    let lines = shown + usize::from(rows > CHIPS);
    let tall = |lines: usize| lines as f32 * (CHIP_H + CHIP_GAP) - CHIP_GAP;
    let x = slot.right() + GAP_X * 0.6;
    let w = (width - x - EDGE).clamp(CHIP_W, NODE_W);
    let beside = Rect { x, y: slot.y, w, h: 0. };
    let below = Rect {
        x: slot.x + TRUNK + BRANCH,
        y: slot.bottom() + 2. * CHIP_GAP,
        w: NODE_W - TRUNK - BRANCH,
        h: 0.,
    };
    let free = |rect: &Rect| {
        let most = Rect { h: tall(lines.max(CHIPS)), ..*rect }.grown(CHIP_GAP);
        most.right() - CHIP_GAP + EDGE <= width && !near.iter().any(|s| s.meets(&most))
    };
    for (side, rect) in [(Side::Beside, beside), (Side::Below, below)] {
        if free(&rect) {
            return Chips { side, rect: Rect { h: tall(lines), ..rect }, shown };
        }
    }
    let rect = Rect { x: slot.x + 10., y: slot.bottom() - 5., w: NODE_W - 20., h: CHIP_H };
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
    pub fn branches(&self) -> bool {
        matches!(self.side, Side::Beside | Side::Below)
    }

    pub fn row(&self, line: usize, depth: usize) -> Rect {
        let indent = INDENT * depth.min(3) as f32;
        let y = self.rect.y + line as f32 * (CHIP_H + CHIP_GAP);
        Rect { x: self.rect.x + indent, y, w: self.rect.w - indent, h: CHIP_H }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Batch, State::*, sample};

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
    fn each_batch_is_a_column_and_its_subagents_have_room() {
        let mut graph = sample(
            &[
                ("a", Done, None),
                ("b", Working, None),
                ("b1", Working, Some("b")),
                ("c", Working, None),
            ],
            &[],
        );
        let batch = |steps: &[usize]| Batch { title: "".into(), steps: steps.into() };
        graph.batches = vec![batch(&[0]), batch(&[1, 3])];
        let mut places = Places::default();
        for compact in [false, true] {
            graph.compact = compact;
            places.stack(&graph, 600.);
            let [a, b, c] = ["a", "b", "c"].map(|id| places.slot(&id.into()).unwrap());
            assert!(a.x < b.x && b.x == c.x && c.y > b.bottom());
            let side = chips(b, 1, &[a, c], b.right() + GAP_X, false).side;
            assert_eq!(side, if compact { Side::Folded } else { Side::Below });
        }
        let height = |places: &Places| places.slot(&"c".into()).unwrap().bottom();
        places.stack(&graph, 100.);
        assert!(height(&places) > 100., "si no cabe, se desplaza");
    }

    #[test]
    fn new_steps_leave_the_others_where_they_were() {
        let steps = [("a", Done, None), ("b", Working, None), ("c", Pending, None)];
        let mut places = Places::default();
        places.arrange(&sample(&steps[..2], &[("a", "b")]), |_| SLOT_H, 3, 700., None, &[]);
        places.put("a".into(), (400., 90.));
        let before = ["a", "b"].map(|id| places.spot(&id.into()));
        let grown = sample(&steps, &[("a", "b"), ("a", "c")]);
        let b = places.slot(&"b".into()).unwrap();
        let branches = Rect { y: b.bottom() + 8., h: 100., ..b };
        places.arrange(&grown, |_| SLOT_H, 3, 700., None, &[branches]);
        assert!(!places.slot(&"c".into()).unwrap().meets(&branches), "respeta los subagentes");
        assert_eq!(["a", "b"].map(|id| places.spot(&id.into())), before);
        apart(&["a", "b", "c"].map(|id| places.spot(&id.into()).unwrap()));
        places.arrange(&grown, |_| SLOT_H, 1, 700., None, &[]);
        assert_eq!(places.spot(&"a".into()), before[0], "lo colocado a mano se respeta");
    }

    #[test]
    fn a_step_added_between_others_takes_its_place_and_a_loop_moves_nothing() {
        let steps = [("a", Done, None), ("b", Working, None), ("c", Pending, None)];
        let mut places = Places::default();
        places.arrange(&sample(&steps[..2], &[("a", "b")]), |_| SLOT_H, 4, 700., None, &[]);
        let mut looped = Places::default();
        looped.arrange(&sample(&steps[..2], &[("a", "b")]), |_| SLOT_H, 4, 700., None, &[]);
        let before = ["a", "b"].map(|id| places.spot(&id.into()).unwrap());

        places.arrange(&sample(&steps, &[("a", "c"), ("c", "b")]), |_| SLOT_H, 4, 700., None, &[]);
        let [a, b, c] = ["a", "b", "c"].map(|id| places.spot(&id.into()).unwrap());
        assert_eq!((a, c), (before[0], before[1]), "ocupa el sitio del que ahora va detrás");
        assert!(b.0 > c.0 && b.1 == c.1);

        let links = [("a", "b"), ("b", "c"), ("c", "a")];
        looped.arrange(&sample(&steps, &links), |_| SLOT_H, 4, 700., None, &[]);
        assert_eq!(["a", "b"].map(|id| looped.spot(&id.into()).unwrap()), before);
    }

    #[test]
    fn a_step_that_asks_grows_without_covering_the_others_or_moving_the_first() {
        let steps = [("a", Done, None), ("b", Waiting, None), ("c", Working, None)];
        let graph = sample(&steps, &[("a", "b"), ("a", "c")]);
        let mut places = Places::default();
        places.arrange(&graph, |_| SLOT_H, 3, 700., None, &[]);
        let before = places.spot(&"a".into());
        let asks = |ix| if ix == 1 { 300. } else { SLOT_H };
        places.arrange(&graph, asks, 3, 700., None, &[]);
        let [a, b, c] = ["a", "b", "c"].map(|id| places.slot(&id.into()).unwrap());
        assert_eq!((Some((a.x, a.y)), b.h, c.h), (before, 300., SLOT_H));
        assert!(!b.meets(&c) && b.y >= MARGIN && c.y >= MARGIN);
    }

    #[test]
    fn the_step_being_looked_at_stays_when_others_grow_or_appear() {
        let steps = [
            ("a", Done, None),
            ("b", Waiting, None),
            ("c", Working, None),
            ("d", Pending, None),
            ("e", Working, None),
        ];
        let links = [("a", "b"), ("a", "c"), ("b", "d"), ("a", "e")];
        let mut places = Places::default();
        places.arrange(&sample(&steps[..4], &links[..3]), |_| SLOT_H, 3, 700., Some(2), &[]);
        places.put("d".into(), (700., 20.));
        let before = ["c", "d"].map(|id| places.spot(&id.into()));
        let asks = |ix| if ix == 1 { 300. } else { SLOT_H };
        places.arrange(&sample(&steps, &links), asks, 3, 700., Some(2), &[]);
        assert_eq!(["c", "d"].map(|id| places.spot(&id.into())), before);
        let slots = ["a", "b", "c", "d", "e"].map(|id| places.slot(&id.into()).unwrap());
        for (ix, slot) in slots.iter().enumerate() {
            assert!(!slots[ix + 1..].iter().any(|other| other.meets(slot)), "{slots:?}");
        }
    }

    #[test]
    fn subagents_take_free_room_or_fold_without_moving_anything() {
        let agent = slot((MARGIN, 300.), SLOT_H);
        let next = slot((MARGIN + NODE_W + GAP_X, 300.), SLOT_H);
        let under = slot((MARGIN, 300. + SLOT_H + GAP_BAND), SLOT_H);
        let one = chips(agent, 1, &[], 900., false);
        assert_eq!((one.side, one.shown), (Side::Beside, 1));
        for rows in 2..20 {
            let more = chips(agent, rows, &[], 900., false);
            assert_eq!(more.row(0, 0), one.row(0, 0), "los que ya estaban no se mueven");
            assert!(more.rect.bottom() < agent.bottom() + GAP_Y, "no llega al paso de debajo");
            assert_eq!(more.shown, if rows > CHIPS { CHIPS - 1 } else { rows });
        }
        assert!(one.row(0, 1).x > one.row(0, 0).x && one.row(0, 1).right() == one.rect.right());
        assert_eq!(chips(agent, 9, &[], 900., true).shown, 9);
        for (near, width) in [(vec![next], 900.), (vec![], 400.)] {
            assert_eq!(chips(agent, 3, &near, width, false).side, Side::Below);
        }
        let tight = chips(agent, 3, &[next, under], 900., false);
        assert_eq!((tight.side, tight.shown), (Side::Folded, 0));
        assert!(!tight.rect.meets(&under));
        assert_eq!(chips(agent, 3, &[next, under], 900., true).side, Side::Over);
    }
}
