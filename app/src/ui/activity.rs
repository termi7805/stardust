use gpui::{
    AnyElement, App, Context, Div, Entity, Rgba, StyleRefinement, Window, div, prelude::*, relative,
};
use stardust_core::{
    Node, NodeKind, ToolCall,
    run::{Content, Transcript},
};
use stardust_texts::t;

use super::{
    log_view::LogView,
    pane::edge,
    phases::{engine_label, money, security_label},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Model, View},
    scale, text,
    theme::*,
};

const MAX_STEPS: usize = 100;
const ROOMY: f32 = 640.;

pub struct Activity {
    model: Entity<Model>,
    log: Entity<LogView>,
    logged: bool,
    width: f32,
}

struct Line {
    tool: String,
    detail: String,
    failed: bool,
    color: Rgba,
    took: u64,
    bar: (f32, f32),
}

impl Activity {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::JOBS | Changes::TALK | Changes::VIEW | Changes::CLOCK;
        watch(&model, mask, cx);
        let log = cx.new(|cx| LogView::new(model.clone(), cx));
        Self { model, log, logged: false, width: 0. }
    }

    pub fn fit(&mut self, width: f32) {
        self.width = width;
    }

    fn lines(&self, cx: &App) -> (Vec<Line>, usize) {
        let model = self.model.read(cx);
        let now = text::now_ms();
        let (talk, node) = match model.view {
            View::Session(_) => (model.open_one().and_then(|(_, open)| open.talk()), None),
            _ => (model.tools(), model.selection().map(|(_, node)| node)),
        };
        let Some(talk) = talk else { return (vec![], 0) };
        let whole = node.map(|n| (n.started_at.unwrap_or(0), n.ended_at.unwrap_or(now)));
        let all: Vec<_> = calls(talk, whole, now).collect();
        let hidden = all.len().saturating_sub(MAX_STEPS);
        let forgotten = node.map_or(0, |n| (n.tools() as usize).saturating_sub(all.len()));
        (all.into_iter().skip(hidden).collect(), hidden + forgotten)
    }

    fn list(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let scroll = scale::scroll("tools-scroll", window, cx);
        let (lines, hidden) = self.lines(cx);
        let roomy = self.width >= ROOMY;
        let (name, track) = if roomy { (120., 220.) } else { (64., 56.) };
        let rows = lines.into_iter().map(|line| {
            let Line { color, failed, .. } = line;
            let track = div().relative().w(px(track)).h(px(5.)).flex_none().rounded_full();
            let filled = div()
                .absolute()
                .left(relative(line.bar.0))
                .w(relative(line.bar.1))
                .h_full()
                .rounded_full()
                .bg(color);
            div()
                .h(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .font_family(mono())
                .text_size(SMALL)
                .child(div().w(px(name)).flex_none().truncate().child(line.tool))
                .child(muted().flex_1().min_w_0().truncate().child(line.detail))
                .child(track.bg(COLOR_SURFACE_ELEVATED).child(filled))
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .text_right()
                        .text_color(if failed { color } else { COLOR_TEXT_MUTED })
                        .child(match failed {
                            true => format!("✕ {}", text::duration(line.took)),
                            false => text::duration(line.took),
                        }),
                )
        });
        div()
            .id("tools")
            .size_full()
            .track_scroll(&scroll)
            .overflow_y_scroll()
            .child(
                div()
                    .px(edge(self.width))
                    .pt_1()
                    .pb_5()
                    .flex()
                    .flex_col()
                    .when(hidden > 0, |d| {
                        d.child(muted().pb_1().child(t!(job_view.hidden_steps, n = hidden)))
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    fn facts(&self, node: &Node, logged: bool, cx: &mut Context<Self>) -> Option<Div> {
        let fixes = match &node.spec.kind {
            NodeKind::Command { fix: Some(fix), .. } => {
                Some(t!(job_view.fixes, agent = engine_label(&fix.engine), n = fix.max_attempts))
            }
            NodeKind::Security { fix, .. } => Some(security_label(fix)),
            _ => None,
        };
        let cost = node.spent.cost_usd.map(money);
        let tokens = node.spent.tokens.map(|n| format!("{} {}", text::count(n), t!(run.tokens)));
        let choose = node.tools() > 0 && node.log_lines > 0;
        let view = |id, label, log| {
            tab(id, label, logged == log).h(px(26.)).px_2p5().on_click(cx.listener(
                move |this, _, _, cx| {
                    this.logged = log;
                    cx.notify();
                },
            ))
        };
        let shown = choose || fixes.is_some() || tokens.is_some() || cost.is_some();
        let line = div()
            .flex_none()
            .px(edge(self.width))
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .when(choose, |d| {
                d.child(view("tools-tab", t!(run.tools), false).ml(px(-10.))).child(view(
                    "log-tab",
                    t!(job_view.log),
                    true,
                ))
            })
            .child(muted().flex_1().min_w_0().children(fixes))
            .children(tokens.into_iter().chain(cost).map(|n| muted().flex_none().child(n)));
        shown.then_some(line)
    }
}

fn calls(
    talk: &Transcript,
    whole: Option<(u64, u64)>,
    now: u64,
) -> impl Iterator<Item = Line> + '_ {
    let mut turns = talk.turns.iter().peekable();
    let mut turn = whole.unwrap_or((0, now));
    (talk.first..).zip(&talk.entries).filter_map(move |(at, entry)| {
        while let Some(next) = turns.next_if(|next| whole.is_none() && next.first <= at) {
            turn = (next.started_at, next.ended.map_or(now, |end| end.at));
        }
        let Content::Tool(call) = &entry.content else { return None };
        Some(line(call, turn))
    })
}

fn line(call: &ToolCall, (start, end): (u64, u64)) -> Line {
    let began = call.started_at.unwrap_or(start);
    let stopped = call.ended.and_then(|ended| ended.at);
    let took = stopped.unwrap_or(end).saturating_sub(began);
    let bar = bar(began.saturating_sub(start), took, end.saturating_sub(start));
    let (tool, detail) = (call.tool.clone(), call.detail.clone());
    let failed = call.failed() == Some(true) && !call.stopped();
    Line { tool, detail, failed, color: step_color(call), took, bar }
}

fn bar(from: u64, took: u64, span: u64) -> (f32, f32) {
    const LEAST: f32 = 0.02;
    let part = |ms: u64| ms as f32 / span.max(1) as f32;
    let from = part(from).min(1. - LEAST);
    (from, part(took).min(1. - from).max(LEAST))
}

impl Render for Activity {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let page = div().size_full().flex().flex_col().text_size(TEXT).line_height(LINE);
        let node = match model.view {
            View::Workflow => model.selection().map(|(_, node)| node.clone()),
            _ => None,
        };
        let Some(node) = node else { return page.child(self.list(window, cx)) };
        let logged = node.log_lines > 0 && (self.logged || node.tools() == 0);
        let body = match logged {
            true => {
                let fill = StyleRefinement::default().size_full();
                self.log.clone().cached(fill).into_any_element()
            }
            false if node.tools() == 0 => placeholder(match node.spec.kind {
                NodeKind::Agent { .. } => t!(job_view.no_tools_yet),
                _ => t!(log.none),
            })
            .into_any_element(),
            false => self.list(window, cx),
        };
        page.children(self.facts(&node, logged, cx)).child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{
        ToolEnd,
        run::{Outcome, Write},
    };

    use super::*;

    #[test]
    fn bars_stay_inside_whatever_the_times() {
        for (from, took, span) in
            [(0, 10, 10), (99, 1, 100), (100, 0, 100), (500, 9, 0), (u64::MAX, u64::MAX, 7)]
        {
            let (from, width) = bar(from, took, span);
            assert!((0. ..=0.98).contains(&from) && width >= 0.02 && from + width <= 1.001);
        }
    }

    #[test]
    fn each_call_of_a_session_is_measured_against_its_own_turn() {
        let mut talk = Transcript::default();
        let mut put = |say: &dyn Fn(&Transcript) -> Vec<Write>| {
            for write in say(&talk) {
                assert!(talk.write(write).is_ok());
            }
        };
        let call = |at| ToolCall { started_at: Some(at), ..ToolCall::default() };
        put(&|t| vec![t.starting(100)]);
        put(&|t| vec![t.calling("a", call(150))]);
        put(&|t| {
            let end = ToolEnd::new(Some(200), false);
            t.ending(&"a".try_into().unwrap(), end).into_iter().collect()
        });
        put(&|t| t.finishing(Outcome::Done, None, 200).into_iter().collect());
        put(&|t| vec![t.starting(900)]);
        put(&|t| vec![t.calling("b", call(950))]);
        let lines: Vec<_> = calls(&talk, None, 1000).map(|l| (l.took, l.bar)).collect();
        assert_eq!(lines, [(50, (0.5, 0.5)), (50, (0.5, 0.5))]);
    }
}
