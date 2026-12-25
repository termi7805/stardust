use std::{collections::HashMap, rc::Rc};

use stardust_core::{EdgeSpec, JobId, NodeId};

pub const NODE_W: f32 = crate::theme::LAYOUT_WORKFLOW_NODE_WIDTH_PX;
pub const NODE_H: f32 = 132.;
pub const GAP_X: f32 = 84.;
const GAP_Y: f32 = 32.;
const MARGIN: f32 = 24.;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub nodes: Vec<(f32, f32)>,
    pub levels: usize,
    pub width: f32,
    pub height: f32,
}

pub fn layout<'a>(ids: impl IntoIterator<Item = &'a NodeId>, edges: &[EdgeSpec]) -> Layout {
    let ids: Vec<&NodeId> = ids.into_iter().collect();
    let index: HashMap<&NodeId, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let edges: Vec<(usize, usize)> =
        edges.iter().filter_map(|e| Some((*index.get(&e.from)?, *index.get(&e.to)?))).collect();

    let mut level = vec![0; ids.len()];
    for _ in 0..ids.len() {
        let mut changed = false;
        for &(a, b) in &edges {
            if level[b] <= level[a] && level[a] + 1 < ids.len() {
                level[b] = level[a] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let levels = level.iter().max().map_or(0, |l| l + 1);
    let mut columns: Vec<Vec<usize>> = vec![vec![]; levels];
    for (node, &l) in level.iter().enumerate() {
        columns[l].push(node);
    }
    let tallest = columns.iter().map(Vec::len).max().unwrap_or(0);
    let span = |n: usize, size: f32, gap: f32| n as f32 * size + n.saturating_sub(1) as f32 * gap;
    let height = span(tallest, NODE_H, GAP_Y) + 2. * MARGIN;
    let mut nodes = vec![(0., 0.); ids.len()];
    for (l, column) in columns.iter_mut().enumerate() {
        let weight = |node: usize| {
            let ys: Vec<f32> = edges.iter().filter(|e| e.1 == node).map(|e| nodes[e.0].1).collect();
            if ys.is_empty() { 0. } else { ys.iter().sum::<f32>() / ys.len() as f32 }
        };
        let mut order: Vec<(f32, usize)> = column.iter().map(|&n| (weight(n), n)).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let top = (height - span(column.len(), NODE_H, GAP_Y)) / 2.;
        for (row, (_, node)) in order.into_iter().enumerate() {
            nodes[node] =
                (MARGIN + l as f32 * (NODE_W + GAP_X), top + row as f32 * (NODE_H + GAP_Y));
        }
    }
    Layout { nodes, levels, width: span(levels, NODE_W, GAP_X) + 2. * MARGIN, height }
}

#[derive(Default)]
pub struct Kept(Option<Placed>);

struct Placed {
    job: JobId,
    ids: Vec<NodeId>,
    edges: Vec<EdgeSpec>,
    layout: Rc<Layout>,
}

impl Kept {
    pub fn of<'a>(
        &mut self,
        job: JobId,
        ids: impl Iterator<Item = &'a NodeId> + Clone,
        edges: &[EdgeSpec],
    ) -> Rc<Layout> {
        let same = |p: &Placed| p.job == job && p.edges == edges && p.ids.iter().eq(ids.clone());
        if let Some(placed) = self.0.as_ref().filter(|p| same(p)) {
            return placed.layout.clone();
        }
        let layout = Rc::new(layout(ids.clone(), edges));
        let (ids, edges) = (ids.cloned().collect(), edges.to_vec());
        self.0 = Some(Placed { job, ids, edges, layout: layout.clone() });
        layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_is_kept_until_the_graph_or_the_job_changes() {
        let id = |s: &str| NodeId::try_from(s).unwrap();
        let edge = |a, b| EdgeSpec { from: id(a), to: id(b), label: String::new() };
        let ids = ["a", "b", "c"].map(id);
        let (line, fork) = ([edge("a", "b"), edge("b", "c")], [edge("a", "b"), edge("a", "c")]);
        let mut kept = Kept::default();
        let mut last = kept.of(JobId(1), ids.iter(), &line);
        assert!(Rc::ptr_eq(&last, &kept.of(JobId(1), ids.iter(), &line)));
        for (job, ids, edges) in
            [(1, &ids[..], &fork), (1, &ids[..2], &fork), (2, &ids[..2], &fork)]
        {
            let new = kept.of(JobId(job), ids.iter(), edges);
            assert!(!Rc::ptr_eq(&last, &new));
            assert_eq!(*new, layout(ids, edges));
            assert!(Rc::ptr_eq(&new, &kept.of(JobId(job), ids.iter(), edges)));
            last = new;
        }
    }

    fn graph(ids: &[&str], edges: &[(&str, &str)]) -> Layout {
        let id = |s: &str| NodeId::try_from(s).unwrap();
        let ids: Vec<NodeId> = ids.iter().map(|s| id(s)).collect();
        let edges: Vec<EdgeSpec> = edges
            .iter()
            .map(|(a, b)| EdgeSpec { from: id(a), to: id(b), label: String::new() })
            .collect();
        layout(&ids, &edges)
    }

    #[test]
    fn columns_follow_the_longest_path() {
        let l = graph(
            &["gate", "plan", "api", "ui", "verify"],
            &[
                ("plan", "api"),
                ("plan", "ui"),
                ("api", "verify"),
                ("ui", "verify"),
                ("verify", "gate"),
                ("plan", "gate"),
            ],
        );
        let x: Vec<f32> = l.nodes.iter().map(|n| n.0).collect();
        assert!(x[1] < x[2] && x[2] == x[3] && x[3] < x[4] && x[4] < x[0]);
        assert_eq!(l.levels, 4);
    }

    #[test]
    fn nodes_never_overlap_and_fit() {
        let l = graph(&["a", "b", "c", "d", "e"], &[("a", "b"), ("a", "c"), ("a", "d")]);
        for (i, a) in l.nodes.iter().enumerate() {
            assert!(a.0 + NODE_W <= l.width && a.1 + NODE_H <= l.height && a.0 >= 0. && a.1 >= 0.);
            for b in &l.nodes[i + 1..] {
                assert!((a.0 - b.0).abs() >= NODE_W || (a.1 - b.1).abs() >= NODE_H);
            }
        }
    }

    #[test]
    fn order_follows_predecessors_and_cycles_terminate() {
        let l = graph(&["a", "b", "x", "y"], &[("a", "y"), ("b", "x")]);
        assert!(l.nodes[3].1 < l.nodes[2].1, "«y» cuelga de «a», que está arriba");
        graph(&["a", "b"], &[("a", "b"), ("b", "a")]);
        assert_eq!(graph(&[], &[]).nodes, []);
    }
}
