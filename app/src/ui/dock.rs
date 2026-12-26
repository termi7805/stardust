use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, Stateful, StyleRefinement,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use stardust_core::{ProjectTask, SessionId, Subject, TaskKind, TaskStatus, run::RunId};
use stardust_texts::t;

use super::{
    act,
    output_view::{OutputView, shown_task},
    phases::phase_name,
    shell::sheet,
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, DockTab, Model, NodeKey, Tab, View},
    text::{self, told},
    theme::*,
};

const TALL: f32 = 380.;
const MOST: f32 = 0.5;

pub struct Dock {
    model: Entity<Model>,
    events: Entity<EventBus>,
    output: Entity<OutputView>,
    tall: bool,
}

impl Dock {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::DOCK | Changes::VIEW | Changes::STATUS;
        watch(&model, mask | Changes::SESSIONS | Changes::PROJECTS, cx);
        Self {
            events: cx.new(|cx| EventBus::new(model.clone(), cx)),
            output: cx.new(|cx| OutputView::new(model.clone(), cx)),
            model,
            tall: false,
        }
    }

    fn does(
        &self,
        id: &'static str,
        label: &'static str,
        look: Look,
        enabled: bool,
        run: fn(&mut Model),
    ) -> Stateful<Div> {
        let model = self.model.clone();
        button(id, label, look, enabled).on_click(move |_, _, cx| {
            if enabled {
                act(&model, cx, run);
            }
        })
    }

    fn tab(&self, tab: DockTab, shown: DockTab, alone: bool) -> AnyElement {
        let name = match tab {
            DockTab::Project => t!(serving.title),
            DockTab::Setup => t!(setup.title),
            DockTab::Events => t!(events.title),
        };
        if alone {
            return div().pl_2().font_weight(FontWeight::SEMIBOLD).child(name).into_any_element();
        }
        let model = self.model.clone();
        button(("dock-tab", tab as usize), name, Look::Ghost, true)
            .h(px(26.))
            .px_2p5()
            .rounded(px(RADIUS_BADGE))
            .when(tab == shown, |b| b.bg(veil(0.13)).text_color(COLOR_TEXT_PRIMARY))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.show_dock(Some(tab))))
            .into_any_element()
    }

    fn project(&self, model: &Model, session: SessionId) -> Div {
        let task = model.task(session, TaskKind::Start);
        let command = match model.running(session) {
            Some(task) => Some(task.command.as_str()),
            None => model.command(session, TaskKind::Start),
        };
        let state = task.and_then(|task| match &task.status {
            TaskStatus::Running => None,
            TaskStatus::Stopping => Some((t!(serving.stopping).to_owned(), COLOR_TEXT_MUTED)),
            TaskStatus::Stopped => Some((t!(serving.stopped).to_owned(), COLOR_TEXT_MUTED)),
            TaskStatus::Ended { code: Some(0) } => {
                Some((t!(serving.ended_alone).to_owned(), COLOR_TEXT_MUTED))
            }
            TaskStatus::Ended { code: Some(code) } => {
                Some((t!(serving.ended, code = code), COLOR_SEMANTIC_FAULT))
            }
            TaskStatus::Ended { code: None } | TaskStatus::Failed { .. } => {
                Some((t!(job.failed).to_owned(), COLOR_SEMANTIC_FAULT))
            }
        });
        let link = model.running(session).and_then(address).map(|url| {
            let open = url.clone();
            button("open-project", "", Look::Ghost, true)
                .aria_label(t!(serving.open_it))
                .px_2()
                .text_color(COLOR_ACCENT_CERENKOV)
                .child(url)
                .child(glyph("link", 14., COLOR_ACCENT_CERENKOV))
                .on_click(move |_, _, cx| cx.open_url(&open))
        });
        let toggle = match model.running(session) {
            Some(_) => {
                let stops = model.stops(session);
                self.does("stop-project", t!(serving.stop), Look::Soft, stops, Model::stop_here)
            }
            None => {
                let starts = model.starts(session);
                self.does("start-project", t!(serving.go), Look::Soft, starts, Model::start_here)
            }
        };
        let command = command.map(str::to_owned);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                muted()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(SMALL)
                    .children(command),
            )
            .children(state.map(|(text, color)| {
                div().flex_none().text_size(SMALL).text_color(color).child(text)
            }))
            .children(link)
            .child(toggle)
    }

    fn setup(&self, task: &ProjectTask) -> Div {
        let line = muted().flex_1().min_w_0().truncate().font_family(mono()).text_size(SMALL);
        line.child(task.command.clone())
    }
}

pub fn address(task: &ProjectTask) -> Option<String> {
    task.port.map(|port| format!("http://localhost:{port}"))
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(shown) = model.dock() else { return div() };
        let tabs = model.dock_tabs();
        let alone = tabs.len() == 1;
        let bar = div().flex_none().p_0p5().flex().gap_0p5().rounded(px(RADIUS_PANEL_CONTROL));
        let bar = bar.when(!alone, |d| d.bg(veil(0.05)));
        let bar = bar.children(tabs.into_iter().map(|tab| self.tab(tab, shown, alone)));
        let about = match (shown, model.view) {
            (DockTab::Project, View::Session(session)) => self.project(model, session),
            (DockTab::Setup, _) => {
                shown_task(model).map_or_else(|| div().flex_1(), |task| self.setup(task))
            }
            _ => div().flex_1(),
        };
        let most = window.viewport_size().height * MOST;
        let height = if self.tall { px(TALL).min(most) } else { px(LAYOUT_BOTTOM_DOCK_HEIGHT_PX) };
        let resize = cx.listener(|this, _, _, cx| {
            this.tall = !this.tall;
            cx.notify();
        });
        let close = |m: &mut Model| m.show_dock(None);
        let target = self.model.clone();
        let fill = StyleRefinement::default().size_full();
        let body = match shown {
            DockTab::Events => self.events.clone().cached(fill).into_any_element(),
            DockTab::Project | DockTab::Setup => {
                self.output.clone().cached(fill).into_any_element()
            }
        };
        let (icon, label) = match self.tall {
            true => ("chevron", t!(events.shrink)),
            false => ("chevron-up", t!(events.grow)),
        };
        sheet()
            .flex_none()
            .mt_2()
            .h(height)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(44.))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bar)
                    .child(about)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .child(
                                icon_button("tall", icon, label, Look::Ghost, true)
                                    .on_click(resize),
                            )
                            .child(
                                dismiss("fold").on_click(move |_, _, cx| act(&target, cx, close)),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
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
                                                m.open_step(key.clone(), Tab::Talk)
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
