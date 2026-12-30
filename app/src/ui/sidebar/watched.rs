use gpui::{AnyElement, Context, Stateful, Transformation, div, percentage, prelude::*, svg};
use stardust_core::watch::{Execution, Group, State};
use stardust_texts::t;

use super::{STEPS, Sidebar, toggle};
use crate::{
    model::{Model, View, folder_name, watched_program, watched_title},
    theme::*,
    ui::{
        act,
        watched::{state_color, state_label},
        widgets::*,
    },
};

const MAX_RUNS: usize = 6;

impl Sidebar {
    pub(super) fn shown_groups<'a>(&self, model: &'a Model) -> (Vec<&'a Group>, usize) {
        let mut all: Vec<&Group> = model.watched.iter().collect();
        all.sort_by_key(|group| (!group.open(), std::cmp::Reverse(group.started_at)));
        let done = all.iter().filter(|group| !group.open()).count();
        let mut left = if self.outside { usize::MAX } else { super::MAX_DONE };
        all.retain(|group| {
            let shown = group.open() || left > 0 || model.on(View::Watched(group.id));
            left = left.saturating_sub(usize::from(!group.open()));
            shown
        });
        (all, done)
    }

    pub(super) fn watched_spins(&self, model: &Model) -> bool {
        let works = |group: &Group| {
            group.session().is_none()
                && !self.closed.contains(&group.id)
                && group.runs.iter().any(|run| run.state == State::Working)
        };
        model.watched.iter().any(works)
    }

    pub(super) fn watched(
        &self,
        group: &Group,
        model: &Model,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let id = group.id;
        let chosen = model.on(View::Watched(id)).then(|| model.watched_run()).flatten();
        let active = model.on(View::Watched(id)) && chosen.is_none();
        let title = match &group.origin.program {
            Some(_) => watched_program(group),
            None => format!("{} · {}", t!(watched.terminal), folder_name(&group.folder)),
        };
        let title = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
            .child(title);
        let target = self.model.clone();
        let row = row(("watched", id), active)
            .on_click(move |_, _, cx| act(&target, cx, |m| m.open_watched(id, None)))
            .child(dot(state_color(group.state())))
            .child(title);
        if let Some(run) = group.session() {
            let waits = (run.state == State::Waiting).then(|| {
                let label = div().flex_none().text_size(SMALL);
                label.text_color(COLOR_SEMANTIC_CHECKPOINT).child(state_label(run.state))
            });
            return vec![row.children(waits).into_any_element()];
        }
        let mut open: Vec<_> = group.runs.iter().filter(|run| !run.state.over()).collect();
        open.sort_by_key(|run| (run.started_at, run.id));
        let folded = self.closed.contains(&id);
        let count = muted().text_size(SMALL).font_features(even());
        let row = row.child(count.child(group.runs.len().to_string()));
        let row = row.when(!open.is_empty(), |d| {
            let (icon, label) = match folded {
                true => ("chevron", t!(watched.unfold_runs)),
                false => ("chevron-up", t!(watched.fold_runs)),
            };
            d.child(
                icon_button(("fold-watched", id), icon, label, Look::Ghost, true)
                    .size(px(22.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        toggle(&mut this.closed, id);
                        cx.notify();
                    })),
            )
        });
        let mut rows = vec![row.into_any_element()];
        if folded || open.is_empty() {
            return rows;
        }
        let more = open.len().saturating_sub(MAX_RUNS);
        let shown = open
            .iter()
            .take(MAX_RUNS)
            .map(|run| self.watched_run(id, run, chosen.is_some_and(|chosen| chosen.id == run.id)));
        let target = self.model.clone();
        let more = (more > 0).then(|| {
            line(("watched-more", id as usize), false)
                .on_click(move |_, _, cx| act(&target, cx, |m| m.open_watched(id, None)))
                .child(muted().pl(px(22.)).child(t!(graph.more, n = more)))
        });
        let inside = div().id(("watched-runs", id)).ml(px(18.)).flex().flex_col();
        rows.push(inside.children(shown).children(more).into_any_element());
        rows
    }

    fn watched_run(&self, group: u32, run: &Execution, active: bool) -> Stateful<gpui::Div> {
        let (target, id) = (self.model.clone(), run.id);
        let turn = Transformation::rotate(percentage(f32::from(self.step) / f32::from(STEPS)));
        let sign = match run.state {
            State::Working => svg()
                .path("wait")
                .flex_none()
                .size(px(12.))
                .text_color(COLOR_ACCENT_CERENKOV)
                .with_transformation(turn)
                .into_any_element(),
            state => div()
                .w(px(12.))
                .flex()
                .justify_center()
                .child(dot(state_color(state)))
                .into_any_element(),
        };
        line(("watched-run", (group as usize) << 16 | id as usize), active)
            .on_click(move |_, _, cx| act(&target, cx, |m| m.open_watched(group, Some(id))))
            .child(sign)
            .child(muted().flex_1().min_w_0().truncate().child(watched_title(run)))
    }
}

fn line(id: (&'static str, usize), active: bool) -> Stateful<gpui::Div> {
    row(id, active).h(px(26.)).text_size(SMALL)
}
