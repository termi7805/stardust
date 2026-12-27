use std::ops::Range;

use gpui::{
    Context, Entity, ListHorizontalSizingBehavior, UniformListScrollHandle, Window, div,
    prelude::*, uniform_list,
};
use stardust_texts::t;

use super::{act, watch, widgets::*};
use crate::{
    model::{Changes, Model, NodeKey},
    scale::{Part, keep},
    theme::*,
};

pub struct LogView {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
    source: Option<(NodeKey, u32)>,
}

impl LogView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::LOG | Changes::STATUS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if !changes.intersects(Changes::LOG) {
                return;
            }
            let source = model.read(cx).log.source().cloned();
            let changed = source != this.source;
            this.source = source;
            if changed || this.scroll.is_scrolled_to_end().unwrap_or(true) {
                this.scroll.scroll_to_bottom();
            }
        })
        .detach();
        let source = model.read(cx).log.source().cloned();
        let scroll = keep(UniformListScrollHandle::new(), Part::Code, cx);
        scroll.scroll_to_bottom();
        Self { model, scroll, source }
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let log = &self.model.read(cx).log;
        if let Some(error) = &log.error {
            return placeholder(t!(log.failed, error = error)).into_any_element();
        }
        if log.total() == 0 {
            return placeholder(t!(log.none)).into_any_element();
        }
        let digits = log.total().to_string().len();
        let widest = log.widest().map(|ix| ix as usize);
        let list = uniform_list(
            "log",
            log.total() as usize,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                if range.len() > 1 || this.model.read(cx).log.total() == 1 {
                    let visible = range.start as u64..range.end as u64;
                    act(&this.model, cx, |m| m.read_log(visible));
                }
                let log = &this.model.read(cx).log;
                range
                    .map(|ix| {
                        let line = log.line(ix as u64).cloned();
                        div()
                            .h(code_row())
                            .px_5()
                            .flex()
                            .gap_3()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(COLOR_SYNTAX_COMMENT)
                                    .child(format!("{:>digits$}", ix + 1)),
                            )
                            .child(match line {
                                Some(line) => div().flex_none().child(line),
                                None => div().text_color(COLOR_SYNTAX_COMMENT).child("…"),
                            })
                    })
                    .collect()
            }),
        );
        div()
            .size_full()
            .py_2()
            .font_family(mono())
            .text_size(code_small())
            .text_color(COLOR_TEXT_MUTED)
            .on_scroll(cx.listener(|this, _, _, _| {
                this.scroll.0.borrow_mut().deferred_scroll_to_item = None;
            }))
            .child(
                list.with_width_from_item(widest)
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.scroll)
                    .size_full(),
            )
            .into_any_element()
    }
}
