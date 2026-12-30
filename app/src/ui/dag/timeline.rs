use std::rc::Rc;

use gpui::{
    Context, Div, Pixels, Render, SharedString, Stateful, WeakEntity, Window, div, prelude::*,
    relative,
};

use super::{Dag, LETTER, state_color};
use crate::{
    graph::{Graph, State, Try},
    text,
    theme::*,
    ui::widgets::*,
};

const LANE: f32 = 26.;
const LANES: usize = 4;
const PAD: f32 = 20.;
const QUIET: f32 = 0.09;
const LEAST: f32 = 0.004;
const ROOMY: f32 = 56.;
const TIME: f32 = 54.;

#[derive(Clone, Debug, PartialEq)]
struct Span {
    step: usize,
    name: SharedString,
    state: State,
    cost: Option<SharedString>,
    lane: usize,
    from: f32,
    wide: f32,
    room: f32,
    took: u64,
    going: bool,
}

fn spans(graph: &Graph, now: u64) -> Vec<Span> {
    let mut found = vec![];
    for step in graph.main() {
        for one in &graph.steps[step].tries {
            found.push((step, one, one.from, one.to.unwrap_or(now).max(one.from)));
        }
    }
    found.sort_by_key(|&(step, _, from, _)| (from, step));
    let mut marks: Vec<u64> = found.iter().flat_map(|f| [f.2, f.3]).collect();
    marks.sort_unstable();
    marks.dedup();
    let works =
        |f: &(usize, &Try, u64, u64)| !graph.steps[f.0].waits && f.1.state != State::Waiting;
    let busy = |a: u64, b: u64| found.iter().any(|f| works(f) && f.2 <= a && f.3 >= b);
    let pieces: Vec<(u64, bool)> =
        marks.windows(2).map(|m| (m[1] - m[0], busy(m[0], m[1]))).collect();
    let work: u64 = pieces.iter().filter(|p| p.1).map(|p| p.0).sum();
    let most = if work == 0 { f32::MAX } else { work as f32 * QUIET };
    let mut at = vec![0.];
    for (long, busy) in pieces {
        let long = if busy { long as f32 } else { (long as f32).min(most) };
        at.push(at[at.len() - 1] + long);
    }
    let whole = at[at.len() - 1].max(1.);
    let place = |ms: u64| marks.binary_search(&ms).map_or(0., |ix| at[ix] / whole);
    let mut ends: Vec<u64> = vec![];
    let spans = found.into_iter().map(|(step, one, from, to)| {
        let lane = ends.iter().position(|end| *end <= from).unwrap_or(ends.len());
        match ends.get_mut(lane) {
            Some(end) => *end = to,
            None => ends.push(to),
        }
        let left = place(from).min(1. - LEAST);
        let wide = (place(to) - left).max(LEAST);
        let (name, state, took) = (one.name.clone(), one.state, to - from);
        let cost = one.cost.clone();
        let going = one.to.is_none();
        Span { step, name, state, cost, lane, from: left, wide, room: 1. - left, took, going }
    });
    let mut spans: Vec<Span> = spans.collect();
    let mut next = vec![1.; ends.len()];
    for span in spans.iter_mut().rev() {
        span.room = next[span.lane] - span.from;
        next[span.lane] = span.from;
    }
    spans
}

pub struct Timeline {
    dag: WeakEntity<Dag>,
    graph: Rc<Graph>,
    spans: Vec<Span>,
    selected: Option<usize>,
    width: f32,
}

impl Timeline {
    pub fn new(dag: WeakEntity<Dag>, graph: Rc<Graph>) -> Self {
        Self { dag, graph, spans: vec![], selected: None, width: 0. }
    }

    pub fn show(
        &mut self,
        graph: Rc<Graph>,
        selected: Option<usize>,
        width: f32,
        cx: &mut Context<Self>,
    ) {
        self.spans = spans(&graph, text::now_ms());
        (self.graph, self.selected, self.width) = (graph, selected, width);
        cx.notify();
    }

    fn lanes(&self) -> usize {
        self.spans.iter().map(|s| s.lane + 1).max().unwrap_or(0)
    }

    pub fn height(&self) -> Pixels {
        match self.lanes().min(LANES) {
            0 => px(0.),
            lanes => px(lanes as f32 * LANE + PAD),
        }
    }

    fn span(&self, ix: usize, span: &Span) -> Stateful<Div> {
        let color = state_color(span.state);
        let quiet = span.state == State::Done && self.selected != Some(span.step);
        let step = &self.graph.steps[span.step];
        let (dag, id) = (self.dag.clone(), step.id.clone());
        let took = text::so_far(span.took, span.going);
        let whose = match span.name.starts_with(&*step.name) {
            true => String::new(),
            false => format!("{} · ", step.name),
        };
        let took = [Some(took), span.cost.as_ref().map(ToString::to_string)];
        let took = took.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let tip = SharedString::from(format!("{whose}{} · {took}", span.name));
        let (wide, room) = (span.wide * self.width, span.room * self.width);
        let name = span.name.chars().count() as f32 * LETTER + 4.;
        let time = TIME.max(took.chars().count() as f32 * LETTER);
        div()
            .id(("span", ix))
            .absolute()
            .top(px(span.lane as f32 * LANE))
            .left(relative(span.from))
            .w(relative(span.wide))
            .h(px(LANE))
            .pr(px(if wide > 6. { 2. } else { 0.5 }))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                dag.update(cx, |dag, cx| dag.select(&id, cx)).ok();
            })
            .tooltip(move |_, cx| tip_view(tip.clone(), cx))
            .child(div().h(px(4.)).w_full().rounded_full().bg(if quiet {
                fade(color, 0.55)
            } else {
                color
            }))
            .when(room >= name.min(ROOMY), |d| {
                d.child(
                    div()
                        .w(px(room - 6.))
                        .pt(px(2.))
                        .flex()
                        .gap_1p5()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(SMALL)
                        .line_height(px(16.))
                        .text_color(if quiet { COLOR_TEXT_MUTED } else { COLOR_TEXT_PRIMARY })
                        .child(div().min_w_0().truncate().child(span.name.clone()))
                        .when(room >= name + time, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_features(even())
                                    .text_color(COLOR_SYNTAX_COMMENT)
                                    .child(took),
                            )
                        }),
                )
            })
    }
}

impl Render for Timeline {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let spans = self.spans.iter().enumerate().map(|(ix, span)| self.span(ix, span));
        if self.spans.is_empty() {
            return div();
        }
        div().size_full().pt_2p5().child(
            div()
                .id("lanes")
                .size_full()
                .overflow_y_scroll()
                .child(div().relative().w_full().h(px(self.lanes() as f32 * LANE)).children(spans)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{State::*, sample};

    fn timed(times: &[(State, u64, Option<u64>, bool)]) -> Graph {
        let names: Vec<String> = (0..times.len()).map(|i| i.to_string()).collect();
        let steps: Vec<_> =
            times.iter().zip(&names).map(|(t, name)| (name.as_str(), t.0, None)).collect();
        let mut graph = sample(&steps, &[]);
        for (step, &(state, from, to, waits)) in graph.steps.iter_mut().zip(times) {
            step.tries = vec![Try { name: step.name.clone(), from, to, state, cost: None }];
            step.waits = waits;
        }
        graph
    }

    #[test]
    fn parts_last_what_they_took_and_overlapping_ones_get_their_own_lane() {
        let graph = timed(&[
            (Done, 0, Some(100), false),
            (Done, 100, Some(400), false),
            (Working, 100, None, false),
        ]);
        let spans = spans(&graph, 400);
        assert_eq!(spans.iter().map(|s| s.lane).collect::<Vec<_>>(), [0, 0, 1]);
        assert!((spans[0].wide - 0.25).abs() < 0.01 && (spans[1].wide - 0.75).abs() < 0.01);
        assert_eq!(spans[2].took, 300);
        assert!((spans[0].room - spans[0].wide).abs() < 0.01, "la siguiente empieza donde acaba");
    }

    #[test]
    fn waiting_for_a_person_for_days_does_not_squash_the_work() {
        let day = 86_400_000;
        let graph = timed(&[
            (Done, 0, Some(1_000), false),
            (Waiting, 1_000, None, true),
            (Done, day, Some(day + 1_000), false),
        ]);
        let spans = spans(&graph, day + 1_000);
        assert!(spans.iter().all(|s| s.from >= 0. && s.from + s.wide <= 1.01), "{spans:?}");
        assert!(spans[0].wide > 0.4 && spans[2].wide > 0.4, "{spans:?}");
        assert!(super::spans(&sample(&[], &[]), 5).is_empty());
        assert_eq!(super::spans(&timed(&[(Waiting, 5, None, true)]), 5).len(), 1);
    }
}
