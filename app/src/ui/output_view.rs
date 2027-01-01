use std::ops::Range;

use gpui::{
    Context, Entity, ListHorizontalSizingBehavior, UniformListScrollHandle, Window, div,
    prelude::*, uniform_list,
};
use stardust_core::{ProjectTask, TaskKind};
use stardust_texts::t;

use super::{act, watch, widgets::*};
use crate::{
    model::{Changes, DockTab, Model, View},
    output::Source,
    scale::{Part, keep},
    theme::*,
};

pub struct OutputView {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
    source: Option<Source>,
}

impl OutputView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::DOCK | Changes::STATUS | Changes::VIEW, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::DOCK | Changes::STATUS | Changes::VIEW) {
                act(&model, cx, Model::follow_output);
            }
            if !changes.intersects(Changes::OUTPUT) {
                return;
            }
            let source = model.read(cx).output().source();
            let moved = source != this.source;
            this.source = source;
            if moved || this.scroll.is_scrolled_to_end().unwrap_or(true) {
                this.scroll.scroll_to_bottom();
            }
            cx.notify();
        })
        .detach();
        Self { model, scroll: keep(UniformListScrollHandle::new(), Part::Code, cx), source: None }
    }
}

pub fn shown_task(model: &Model) -> Option<&ProjectTask> {
    let kind = match model.dock()? {
        DockTab::Project => TaskKind::Start,
        DockTab::Setup => TaskKind::Setup,
        DockTab::Terminal(_) | DockTab::Events => return None,
    };
    let View::Session(session) = model.view else { return None };
    model.task(session, kind)
}

impl Render for OutputView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(task) = shown_task(model) else {
            let ready = t!(serving.ready);
            return match model.has_sandbox() {
                true => placeholder(ready).into_any_element(),
                false => {
                    placeholder(format!("{ready} {}", t!(serving.ready_open))).into_any_element()
                }
            };
        };
        let output = model.output();
        if output.lines().is_empty() {
            let failure = match &task.status {
                stardust_core::TaskStatus::Failed { failure } => {
                    Some(stardust_texts::failure(failure))
                }
                _ => None,
            };
            let text = match failure {
                Some(failure) => failure,
                None if task.alive() || task.lines > 0 => t!(serving.silent).into(),
                None => t!(serving.no_output).into(),
            };
            return placeholder(text).into_any_element();
        }
        let cut = usize::from(output.cut());
        let list = uniform_list(
            "output",
            output.lines().len() + cut,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let lines = this.model.read(cx).output().lines();
                let line = |ix: usize| {
                    let row = div().h(code_row()).px_4().whitespace_nowrap();
                    match ix.checked_sub(cut) {
                        Some(ix) => row.children(lines.get(ix).cloned()),
                        None => row.text_color(COLOR_SYNTAX_COMMENT).child(t!(serving.cut)),
                    }
                };
                range.map(line).collect()
            }),
        );
        div()
            .size_full()
            .pb_2()
            .font_family(mono())
            .text_size(code_small())
            .text_color(COLOR_TEXT_PRIMARY)
            .on_scroll(cx.listener(|this, _, _, _| {
                this.scroll.0.borrow_mut().deferred_scroll_to_item = None;
            }))
            .child(
                list.with_width_from_item(output.widest().map(|ix| ix + cut))
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.scroll)
                    .size_full(),
            )
            .into_any_element()
    }
}
