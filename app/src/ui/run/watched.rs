use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, relative};
use stardust_core::watch::{Execution, Group, State};
use stardust_texts::t;

use super::{RunView, Title};
use crate::{
    agent::agent,
    model::{hour, watched_name, watched_program},
    text::{
        BLOCK_CHARS, LINE_CHARS, ago, clean, clean_block, model_label, now_ms, short_path, so_far,
    },
    theme::*,
    ui::{
        ShowSettings, act,
        watched::{reason, state_color, state_label, subagent_name},
        widgets::*,
    },
};

const NAMES: f32 = 84.;
const TOOLS: usize = 8;
const COLUMN: f32 = 720.;

fn counts(group: &Group) -> Vec<(usize, State)> {
    let all = [State::Working, State::Waiting, State::Failed, State::Cut, State::Done];
    let count = |state| group.runs.iter().filter(|run| run.state == state).count();
    all.into_iter().map(|state| (count(state), state)).filter(|(n, _)| *n > 0).collect()
}

fn counted(n: usize, state: State) -> String {
    match state {
        State::Working => t!(watched.n_working, n = n),
        State::Waiting => t!(watched.n_waiting, n = n),
        State::Done => t!(watched.n_done, n = n),
        State::Failed => t!(watched.n_failed, n = n),
        State::Cut => t!(watched.n_cut, n = n),
    }
}

fn fact(name: &'static str, value: impl Into<SharedString>, code: bool) -> Div {
    div().flex().gap_3().child(muted().flex_none().w(px(NAMES)).child(name)).child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_features(even())
            .when(code, |d| d.font_family(mono()).text_size(SMALL))
            .child(value.into()),
    )
}

fn facts(run: &Execution) -> Div {
    let folder = clean(&short_path(&run.folder), LINE_CHARS);
    let lasts = so_far(run.took(now_ms()), !run.state.over());
    let since = match run.state.over() {
        true => t!(watched.took, time = hour(run.started_at), took = lasts),
        false => t!(watched.lasts, time = hour(run.started_at), took = lasts),
    };
    let text = |text: &String| clean(text, LINE_CHARS);
    let error = run.error.as_deref().map(|error| clean(&reason(run.backend, error), LINE_CHARS));
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(fact(t!(watched.agent), run.backend.label(), false))
        .child(fact(t!(watched.folder), folder, true))
        .children(run.branch.as_ref().map(|branch| fact(t!(watched.branch), text(branch), true)))
        .children(run.model.as_ref().map(|m| fact(t!(watched.model), model_label(m), false)))
        .child(fact(t!(watched.started), since, false))
        .children(error.map(|error| fact(t!(watched.error), error, false)))
}

fn tools(run: &Execution) -> Option<Div> {
    let most = run.tools.first()?.1.max(1) as f32;
    let line = |(name, times): &(String, u32)| {
        let bar = div().h(px(4.)).rounded_full().bg(fade(COLOR_ACCENT_CERENKOV, 0.55));
        let name = clean(name.rsplit("__").next().unwrap_or(name), LINE_CHARS);
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_size(SMALL)
            .child(div().flex_none().w(px(NAMES)).truncate().font_family(mono()).child(name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bar.w(relative((*times as f32 / most * 0.8).max(0.02))))
                    .child(muted().font_features(even()).child(times.to_string())),
            )
    };
    let shown = run.tools.iter().take(TOOLS).map(line);
    let more = run.tools.len().saturating_sub(TOOLS);
    let more = (more > 0).then(|| muted().text_size(SMALL).child(t!(graph.more, n = more)));
    let list = div().flex().flex_col().gap_2().child(heading(t!(run.tools)));
    Some(list.children(shown).children(more))
}

fn subagents(run: &Execution) -> Option<Div> {
    if run.subagents.is_empty() {
        return None;
    }
    let now = now_ms();
    let mut all: Vec<_> = run.subagents.iter().collect();
    all.sort_by_key(|subagent| subagent.ended_at.is_some());
    let line = |subagent: &&stardust_core::watch::Subagent| {
        let going = subagent.ended_at.is_none();
        let took = subagent.ended_at.unwrap_or(now).saturating_sub(subagent.started_at);
        let color = if going { COLOR_ACCENT_CERENKOV } else { COLOR_SEMANTIC_VERIFIED };
        div()
            .flex()
            .items_center()
            .gap_2p5()
            .child(dot(color))
            .child(div().flex_1().min_w_0().truncate().child(subagent_name(subagent, LINE_CHARS)))
            .child(muted().text_size(SMALL).font_features(even()).child(so_far(took, going)))
    };
    let list = div().flex().flex_col().gap_2().child(heading(t!(watched.subagents)));
    Some(list.children(all.iter().map(line)))
}

fn hidden() -> Div {
    let change = button("change-texts", t!(watched.change), Look::Ghost, true)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowSettings), cx));
    div()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(RADIUS_NODE_CARD))
        .bg(veil(0.05))
        .text_size(SMALL)
        .child(glyph("text", 14., COLOR_TEXT_MUTED))
        .child(muted().flex_1().min_w_0().child(t!(watched.hidden)))
        .child(change)
}

fn said(run: &Execution) -> Vec<Div> {
    let all = [(t!(watched.prompt), &run.prompt), (t!(watched.answer), &run.answer)];
    let shown = all.into_iter().filter_map(|(name, text)| Some((name, text.as_ref()?)));
    shown
        .map(|(name, text)| {
            let text = div()
                .p_3()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(COLOR_SURFACE_VOID)
                .text_size(SMALL)
                .child(clean_block(text, BLOCK_CHARS));
            div().flex().flex_col().gap_2().child(heading(name)).child(text)
        })
        .collect()
}

impl RunView {
    pub(super) fn watched_header(&self, wide: bool, cx: &mut Context<Self>) -> Option<Title> {
        let group = self.model.read(cx).watched_shown()?;
        let session = group.session();
        let program = watched_program(group);
        let title = match session {
            Some(_) => t!(watched.session).to_owned(),
            None => program.clone(),
        };
        let folder = clean(&short_path(&group.folder), LINE_CHARS);
        let since = t!(watched.since, folder = folder, time = hour(group.started_at));
        let under = div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .child(badge(t!(external.badge, program = program), COLOR_SEMANTIC_CHECKPOINT))
            .child(muted().min_w_0().truncate().font_features(even()).child(since));
        let state = div().flex_none().flex().items_center().gap_4().text_size(SMALL);
        let state = match session {
            Some(run) => state.child(badge(state_label(run.state), state_color(run.state))),
            None if wide => state.children(counts(group).into_iter().map(|(n, state)| {
                let dot = dot(state_color(state));
                div().flex().items_center().gap_1p5().child(dot).child(counted(n, state))
            })),
            None => state,
        };
        let state = state.child(badge(t!(watched.only_seen), COLOR_TEXT_MUTED));
        Some((title, Some(under.into_any_element()), Some(state.into_any_element()), vec![]))
    }

    fn watched_details(&self, run: &Execution, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_col().gap_6().child(facts(run)).children(tools(run));
        let body = body.children(subagents(run)).children(said(run));
        body.when(!self.model.read(cx).watch_texts, |d| d.child(hidden()))
    }

    pub(super) fn watched_side(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = self.model.read(cx).watched_run()?;
        let model = self.model.clone();
        let close = dismiss("close-watched")
            .on_click(move |_, _, cx| act(&model, cx, |m| m.choose_watched(None)));
        let name = div().truncate().font_weight(FontWeight::SEMIBOLD).child(watched_name(run));
        let head = div()
            .flex_none()
            .pl_4()
            .pr_3()
            .pt_3()
            .pb_2()
            .flex()
            .items_center()
            .gap_3()
            .child(sign(agent(run.backend).logo, state_color(run.state)))
            .child(div().flex_1().min_w_0().child(name))
            .child(badge(state_label(run.state), state_color(run.state)).text_size(SMALL))
            .child(close);
        let body = div()
            .id("watched-details")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .child(self.watched_details(run, cx));
        Some(div().size_full().flex().flex_col().child(head).child(body).into_any_element())
    }

    pub(super) fn watched_page(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let group = self.model.read(cx).watched_shown()?;
        let Some(run) = group.session() else { return Some(self.dag.clone().into_any_element()) };
        let waits = (run.state == State::Waiting).then(|| {
            let text = div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!(watched.waits_since, time = ago(run.changed_at))),
                )
                .child(muted().child(t!(watched.answer_there)));
            waiting_card()
                .p_4()
                .flex()
                .items_center()
                .gap_3()
                .child(sign("terminal", COLOR_SEMANTIC_CHECKPOINT))
                .child(text)
        });
        let column = div()
            .max_w(px(COLUMN))
            .px_5()
            .pb_6()
            .flex()
            .flex_col()
            .gap_6()
            .children(waits)
            .child(self.watched_details(run, cx));
        let page = div().id("watched-page").size_full().overflow_y_scroll().child(column);
        Some(page.into_any_element())
    }
}
