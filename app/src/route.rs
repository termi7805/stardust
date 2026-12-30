use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

pub type Spot = (f32, f32);

const NEAR: f32 = 4.;
const LEAST: f32 = 20.;
const CURVE: usize = 24;
const ROUND: f32 = 10.;
const BEND: u32 = 60;

pub fn bend(from: Spot, to: Spot) -> Vec<Spot> {
    let middle = f32::midpoint(from.0, to.0);
    let at = |ix: usize| {
        let t = ix as f32 / CURVE as f32;
        let (a, b, c, d) =
            ((1. - t).powi(3), 3. * t * (1. - t).powi(2), 3. * t * t * (1. - t), t.powi(3));
        (a * from.0 + (b + c) * middle + d * to.0, (a + b) * from.1 + (c + d) * to.1)
    };
    (0..=CURVE).map(at).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn middle(&self) -> Spot {
        (self.x + self.w / 2., self.y + self.h / 2.)
    }

    pub fn grown(&self, by: f32) -> Self {
        Self { x: self.x - by, y: self.y - by, w: self.w + 2. * by, h: self.h + 2. * by }
    }

    pub fn meets(&self, other: &Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    pub fn holds(&self, (x, y): Spot) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }

    fn crossed(&self, a: Spot, b: Spot) -> bool {
        let (mut from, mut to) = (0f32, 1f32);
        let sides =
            [(a.0, b.0 - a.0, self.x, self.right()), (a.1, b.1 - a.1, self.y, self.bottom())];
        for (start, run, low, high) in sides {
            if run.abs() < f32::EPSILON {
                if start <= low || start >= high {
                    return false;
                }
                continue;
            }
            let (one, two) = ((low - start) / run, (high - start) / run);
            (from, to) = (from.max(one.min(two)), to.min(one.max(two)));
        }
        from < to
    }
}

pub fn clear<'a>(path: &[Spot], mut rects: impl Iterator<Item = &'a Rect>) -> bool {
    !rects.any(|r| path.windows(2).any(|p| r.crossed(p[0], p[1])))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ends {
    pub from: usize,
    pub to: usize,
    pub back: bool,
}

#[derive(Default)]
pub struct Routes(HashMap<Ends, (Rect, Rect, Vec<Spot>)>);

impl Routes {
    pub fn of(&mut self, links: &[Ends], rects: &[Rect]) -> Vec<Vec<Spot>> {
        let mut old = std::mem::take(&mut self.0);
        let mut paths = Vec::with_capacity(links.len());
        for (lane, ends) in links.iter().enumerate() {
            let (a, b) = (rects[ends.from], rects[ends.to]);
            let known = old.remove(ends).filter(|(x, y, path)| {
                *x == a && *y == b && clear(path, others(rects, ends).map(|(_, r)| r))
            });
            let path = direct(ends, rects)
                .or(known.map(|k| k.2))
                .or_else(|| around(ends, lane, rects))
                .unwrap_or_else(|| curve(a, b, a.bottom() < b.y));
            self.0.insert(*ends, (a, b, path.clone()));
            paths.push(path);
        }
        paths
    }
}

fn others<'a>(rects: &'a [Rect], ends: &Ends) -> impl Iterator<Item = (usize, &'a Rect)> {
    let Ends { from, to, .. } = *ends;
    rects.iter().enumerate().filter(move |(ix, _)| *ix != from && *ix != to)
}

fn curve(a: Rect, b: Rect, down: bool) -> Vec<Spot> {
    let (from, to) = match down {
        true => ((a.middle().0, a.bottom()), (b.middle().0, b.y)),
        false => ((a.right(), a.middle().1), (b.x, b.middle().1)),
    };
    let (one, two) = match down {
        true => {
            let bend = ((to.1 - from.1) * 0.5).max(12.);
            ((from.0, from.1 + bend), (to.0, to.1 - bend))
        }
        false => {
            let bend = ((to.0 - from.0) * 0.5).max(12.);
            ((from.0 + bend, from.1), (to.0 - bend, to.1))
        }
    };
    let at = |t: f32| {
        let mix = |p: f32, q: f32, r: f32, s: f32| {
            let u = 1. - t;
            u * u * u * p + 3. * u * u * t * q + 3. * u * t * t * r + t * t * t * s
        };
        (mix(from.0, one.0, two.0, to.0), mix(from.1, one.1, two.1, to.1))
    };
    (0..=CURVE).map(|i| at(i as f32 / CURVE as f32)).collect()
}

fn direct(ends: &Ends, rects: &[Rect]) -> Option<Vec<Spot>> {
    if ends.back {
        return None;
    }
    let (a, b) = (rects[ends.from], rects[ends.to]);
    let beside = (b.x - a.right() >= LEAST).then(|| curve(a, b, false));
    let below = (b.y - a.bottom() >= LEAST).then(|| curve(a, b, true));
    let near: Vec<Rect> = others(rects, ends).map(|(_, r)| r.grown(NEAR - 1.)).collect();
    beside.into_iter().chain(below).find(|path| clear(path, near.iter()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Right,
    Down,
    Left,
    Up,
}

const WAYS: [Way; 4] = [Way::Right, Way::Down, Way::Left, Way::Up];

fn around(ends: &Ends, lane: usize, rects: &[Rect]) -> Option<Vec<Spot>> {
    let (a, b) = (rects[ends.from], rects[ends.to]);
    let gap = 6. + 4. * (lane % 3) as f32;
    let lines = |near: fn(&Rect) -> (f32, f32), middles: [f32; 2]| {
        let sides = rects.iter().map(near).flat_map(|(low, high)| [low - gap, high + gap]);
        let mut lines: Vec<f32> = sides.chain(middles).filter(|v| *v >= NEAR).collect();
        lines.sort_by(f32::total_cmp);
        lines.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        lines
    };
    let xs = lines(|r| (r.x, r.right()), [a.middle().0, b.middle().0]);
    let ys = lines(|r| (r.y, r.bottom()), [a.middle().1, b.middle().1]);
    let (w, h) = (xs.len(), ys.len());

    let mut shut = vec![[false; 2]; w * h];
    for rect in rects.iter().map(|r| r.grown(NEAR)) {
        let inside = |lines: &[f32], low: f32, high: f32| {
            lines.partition_point(|v| *v <= low)..lines.partition_point(|v| *v < high)
        };
        let (cols, rows) = (inside(&xs, rect.x, rect.right()), inside(&ys, rect.y, rect.bottom()));
        for y in rows.clone() {
            for x in cols.start.saturating_sub(1)..cols.end {
                shut[y * w + x][0] = true;
            }
        }
        for x in cols {
            for y in rows.start.saturating_sub(1)..rows.end {
                shut[y * w + x][1] = true;
            }
        }
    }

    let find = |lines: &[f32], v: f32| lines.iter().position(|l| (l - v).abs() < 0.5);
    let port = |r: &Rect, way: Way| {
        let (cx, cy) = r.middle();
        let (edge, out) = match way {
            Way::Right => ((r.right(), cy), (r.right() + gap, cy)),
            Way::Down => ((cx, r.bottom()), (cx, r.bottom() + gap)),
            Way::Left => ((r.x, cy), (r.x - gap, cy)),
            Way::Up => ((cx, r.y), (cx, r.y - gap)),
        };
        let at = find(&ys, out.1)? * w + find(&xs, out.0)?;
        let free = !others(rects, ends).any(|(_, r)| r.grown(NEAR).crossed(edge, out));
        free.then_some((edge, at))
    };
    let (leave, enter): (&[_], &[_]) = match ends.back {
        true => {
            let any = &[(Way::Down, 0), (Way::Up, 20), (Way::Right, 80)];
            (any, any)
        }
        false => (&[(Way::Right, 0), (Way::Down, 20)], &[(Way::Left, 0), (Way::Up, 20)]),
    };

    let mut best = vec![u32::MAX; w * h * 4];
    let mut came = vec![usize::MAX; w * h * 4];
    let mut queue = BinaryHeap::new();
    for &(way, cost) in leave {
        if let Some((_, at)) = port(&a, way) {
            let state = at * 4 + way as usize;
            best[state] = cost;
            queue.push(Reverse((cost, state)));
        }
    }
    let goals: Vec<_> = enter
        .iter()
        .filter_map(|&(side, cost)| {
            let (edge, at) = port(&b, side)?;
            Some((at, (side as usize + 2) % 4, cost, edge))
        })
        .collect();
    let mut last: Option<(u32, usize, Spot)> = None;
    while let Some(Reverse((cost, state))) = queue.pop() {
        if last.is_some_and(|(found, ..)| found <= cost) {
            break;
        }
        if cost > best[state] {
            continue;
        }
        let (at, way) = (state / 4, state % 4);
        for &(goal, into, extra, edge) in goals.iter().filter(|g| g.0 == at) {
            let turn = if into == way { 0 } else { BEND };
            let total = cost + extra + turn;
            if (into + 2) % 4 != way && last.is_none_or(|(found, ..)| total < found) {
                debug_assert_eq!(goal, at);
                last = Some((total, state, edge));
            }
        }
        let (x, y) = (at % w, at / w);
        for (turned, next) in WAYS.into_iter().enumerate() {
            if (turned + 2) % 4 == way {
                continue;
            }
            let (to, blocked, length) = match next {
                Way::Right if x + 1 < w => (at + 1, shut[at][0], xs[x + 1] - xs[x]),
                Way::Left if x > 0 => (at - 1, shut[at - 1][0], xs[x] - xs[x - 1]),
                Way::Down if y + 1 < h => (at + w, shut[at][1], ys[y + 1] - ys[y]),
                Way::Up if y > 0 => (at - w, shut[at - w][1], ys[y] - ys[y - 1]),
                _ => continue,
            };
            if blocked {
                continue;
            }
            let cost = cost + length.ceil() as u32 + if turned == way { 0 } else { BEND };
            let state = to * 4 + turned;
            if cost < best[state] {
                best[state] = cost;
                came[state] = at * 4 + way;
                queue.push(Reverse((cost, state)));
            }
        }
    }

    let (_, mut state, edge) = last?;
    let mut path = vec![edge];
    loop {
        let at = state / 4;
        path.push((xs[at % w], ys[at / w]));
        if came[state] == usize::MAX {
            let way = WAYS[state % 4];
            path.push(port(&a, way)?.0);
            break;
        }
        state = came[state];
    }
    path.reverse();
    Some(rounded(&path))
}

pub fn elbow(from: Spot, to: Spot) -> Vec<Spot> {
    rounded(&[from, (from.0, to.1), to])
}

fn rounded(path: &[Spot]) -> Vec<Spot> {
    let mut corners: Vec<Spot> = vec![];
    for &p in path {
        if let [.., a, b] = corners[..]
            && ((a.0 == b.0 && b.0 == p.0) || (a.1 == b.1 && b.1 == p.1))
        {
            corners.pop();
        }
        if corners.last() != Some(&p) {
            corners.push(p);
        }
    }
    let far = |a: Spot, b: Spot| (a.0 - b.0).hypot(a.1 - b.1);
    let toward = |a: Spot, b: Spot, by: f32| {
        let share = by / far(a, b).max(0.01);
        (a.0 + (b.0 - a.0) * share, a.1 + (b.1 - a.1) * share)
    };
    let mut smooth = vec![corners[0]];
    for three in corners.windows(3) {
        let (a, b, c) = (three[0], three[1], three[2]);
        let radius = ROUND.min(far(a, b) / 2.).min(far(b, c) / 2.);
        let (from, to) = (toward(b, a, radius), toward(b, c, radius));
        smooth.extend((0..=5).map(|i| {
            let t = i as f32 / 5.;
            let mix = |p: f32, q: f32, r: f32| {
                (1. - t) * (1. - t) * p + 2. * (1. - t) * t * q + t * t * r
            };
            (mix(from.0, b.0, to.0), mix(from.1, b.1, to.1))
        }));
    }
    smooth.push(corners[corners.len() - 1]);
    smooth
}

pub fn around_path(path: &[Spot]) -> Rect {
    let start = path.first().copied().unwrap_or_default();
    let (low, high) = path.iter().fold((start, start), |(low, high), p| {
        ((low.0.min(p.0), low.1.min(p.1)), (high.0.max(p.0), high.1.max(p.1)))
    });
    Rect { x: low.0, y: low.1, w: high.0 - low.0, h: high.1 - low.1 }.grown(1.)
}

pub fn length(path: &[Spot]) -> f32 {
    path.windows(2).map(|p| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1)).sum()
}

pub fn along(path: &[Spot], mut far: f32) -> Spot {
    for p in path.windows(2) {
        let long = (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1);
        if far <= long {
            let share = far / long.max(0.01);
            return (p[0].0 + (p[1].0 - p[0].0) * share, p[0].1 + (p[1].1 - p[0].1) * share);
        }
        far -= long;
    }
    path.last().copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(x: f32, y: f32) -> Rect {
        Rect { x, y, w: 200., h: 40. }
    }

    fn go(from: usize, to: usize, back: bool, rects: &[Rect]) -> Vec<Spot> {
        let path = Routes::default().of(&[Ends { from, to, back }], rects).remove(0);
        for r in rects {
            assert!(clear(&path, [r.grown(-1.)].iter()), "{r:?} {path:?}");
        }
        path
    }

    #[test]
    fn neighbours_are_joined_by_a_plain_curve() {
        let path = go(0, 1, false, &[card(20., 20.), card(300., 120.)]);
        assert_eq!((path[0], path[CURVE]), ((220., 40.), (300., 140.)));
        let path = go(0, 1, false, &[card(20., 20.), card(20., 120.)]);
        assert_eq!((path[0], path[CURVE]), ((120., 60.), (120., 120.)));
    }

    #[test]
    fn a_link_goes_around_the_cards_in_its_way() {
        let rects = [card(20., 60.), card(300., 60.), card(580., 60.)];
        let path = go(0, 2, false, &rects);
        assert_eq!((path[0], path[path.len() - 1]), ((220., 80.), (580., 80.)));
        assert!(length(&path) > 360.);
    }

    #[test]
    fn a_loop_returns_without_touching_any_card() {
        let row = [card(20., 60.), card(300., 60.), card(580., 60.)];
        go(2, 0, true, &row);
        let column = [card(20., 20.), card(20., 100.), card(20., 180.)];
        go(2, 0, true, &column);
    }

    #[test]
    fn a_known_route_is_kept_while_it_stays_clear() {
        let mut rects = vec![card(20., 60.), card(300., 60.), card(580., 60.), card(300., 400.)];
        let link = [Ends { from: 0, to: 2, back: false }];
        let mut routes = Routes::default();
        let first = routes.of(&link, &rects);
        rects[3] = card(300., 500.);
        assert_eq!(routes.of(&link, &rects), first);
        let below = first[0].iter().any(|p| p.1 > 100.);
        rects[3] = card(300., if below { 101. } else { 19. });
        let moved = routes.of(&link, &rects);
        assert!(clear(&moved[0], rects.iter().map(|r| r.grown(-1.)).collect::<Vec<_>>().iter()));
    }

    #[test]
    fn a_path_is_walked_at_a_steady_pace() {
        let path = [(0., 0.), (10., 0.), (10., 30.)];
        assert_eq!(length(&path), 40.);
        assert_eq!([along(&path, 5.), along(&path, 20.)], [(5., 0.), (10., 10.)]);
        assert_eq!(along(&path, 99.), (10., 30.));
    }

    #[test]
    fn cards_on_top_of_each_other_still_get_a_link() {
        let rects = [card(20., 60.), card(30., 70.), card(25., 65.)];
        let path = Routes::default().of(&[Ends { from: 0, to: 1, back: false }], &rects);
        assert!(path[0].len() > 1);
    }
}
