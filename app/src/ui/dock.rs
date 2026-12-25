use std::ops::Range;

use gpui::{
    Context, Entity, FontWeight, StyleRefinement, UniformListScrollHandle, Window, div, prelude::*,
    px, uniform_list,
};
use stardust_core::{Subject, run::RunId};
use stardust_texts::t;

use super::{act, phases::phase_name, shell::sheet, widgets::*};
use crate::{
    model::{Changes, Model, NodeKey, Tab},
    text::{self, told},
    theme::*,
};

const TALL: f32 = 380.;

pub struct Dock {
    events: Entity<EventBus>,
    open: bool,
    tall: bool,
}

impl Dock {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        Self { events: cx.new(|cx| EventBus::new(model, cx)), open: false, tall: false }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }
}

impl Render for Dock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div();
        }
        let height = if self.tall { TALL } else { LAYOUT_BOTTOM_DOCK_HEIGHT_PX };
        let resize = cx.listener(|this, _, _, cx| {
            this.tall = !this.tall;
            cx.notify();
        });
        let fill = StyleRefinement::default().size_full();
        sheet()
            .flex_none()
            .mt_2()
            .h(px(height))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(44.))
                    .flex_none()
                    .pl_4()
                    .pr_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(t!(events.title)))
                    .child(div().flex_1())
                    .child(
                        button(
                            "tall",
                            if self.tall { t!(events.shrink) } else { t!(events.grow) },
                            Look::Ghost,
                            true,
                        )
                        .on_click(resize),
                    )
                    .child(dismiss("fold").on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))),
            )
            .child(div().flex_1().min_h_0().child(self.events.clone().cached(fill)))
    }
}

struct EventBus {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
}

impl EventBus {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&model, |this, _, changes, cx| {
            if changes.intersects(Changes::EVENTS) {
                if this.scroll.is_scrolled_to_end().unwrap_or(true) {
                    this.scroll.scroll_to_bottom();
                }
                cx.notify();
            }
        })
        .detach();
        Self { model, scroll: UniformListScrollHandle::new() }
    }
}

impl Render for EventBus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total = self.model.read(cx).events.len();
        if total == 0 {
            return placeholder(t!(events.none)).into_any_element();
        }
        let list = uniform_list(
            "events",
            total,
            cx.processor(|this, range: Range<usize>, _, cx| {
                let model = this.model.read(cx);
                let events = &model.events;
                range
                    .filter_map(|ix| Some((ix, events.get(ix)?)))
                    .map(|(ix, event)| {
                        let (kind, color) = event_style(event.kind);
                        let about = model.subject(&event.about);
                        let key = node_key(&event.about);
                        let phase = key.as_ref().and_then(|key| model.node(key));
                        let phase = phase.map(phase_name);
                        let model = this.model.clone();
                        let cell = |width: f32| div().w(px(width)).flex_none().truncate();
                        div()
                            .id(ix)
                            .h(ROW)
                            .w_full()
                            .px_4()
                            .flex()
                            .gap_3()
                            .whitespace_nowrap()
                            .text_color(COLOR_TEXT_MUTED)
                            .child(cell(64.).child(text::clock(event.at)))
                            .child(cell(180.).text_color(COLOR_TEXT_PRIMARY).children(about))
                            .child(
                                cell(92.)
                                    .font_family(sans())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color)
                                    .child(kind),
                            )
                            .child(cell(100.).children(phase))
                            .child(div().flex_1().min_w_0().truncate().child(told(&event.notice)))
                            .when_some(key, |d, key| {
                                d.cursor_pointer().hover(|s| s.bg(veil(0.06))).on_click(
                                    move |_, _, cx| {
                                        act(&model, cx, |m| {
                                            if m.node(&key).is_some() {
                                                m.open_node(key.clone(), Tab::Summary)
                                            }
                                        })
                                    },
                                )
                            })
                    })
                    .collect()
            }),
        );
        div()
            .size_full()
            .pb_2()
            .font_family(mono())
            .text_size(SMALL)
            .child(list.track_scroll(&self.scroll).size_full())
            .into_any_element()
    }
}

fn node_key(about: &Subject) -> Option<NodeKey> {
    let Subject::Run { run: RunId::Workflow(job), step: Some(step) } = about else { return None };
    Some((*job, step.as_str().try_into().ok()?))
}
