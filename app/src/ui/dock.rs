use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, ScrollHandle, Stateful, StyleRefinement,
    UniformListScrollHandle, Window, div, prelude::*, uniform_list,
};
use stardust_core::{ProjectTask, SessionId, Subject, TaskKind, TaskStatus, run::RunId};
use stardust_texts::t;

use super::{
    act,
    output_view::{OutputView, shown_task},
    phases::phase_name,
    shell::{center_width, sheet},
    shortcuts::shortcut,
    terminals::{self, Terminals},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, DockTab, Model, NodeKey, Tab, TerminalId, View},
    scale::{Part, keep},
    text::{self, told},
    theme::*,
};

const TALL: f32 = 380.;
const MOST: f32 = 0.5;
const ABOVE: f32 = 280.;
const TIGHT: f32 = 600.;

pub struct Dock {
    model: Entity<Model>,
    events: Entity<EventBus>,
    output: Entity<OutputView>,
    terminals: Entity<Terminals>,
    tall: Option<bool>,
    tabs: ScrollHandle,
    seen: Option<DockTab>,
}

impl Dock {
    pub fn new(model: Entity<Model>, terminals: Entity<Terminals>, cx: &mut Context<Self>) -> Self {
        cx.observe(&terminals, |_, _, cx| cx.notify()).detach();
        let mask = Changes::DOCK | Changes::VIEW | Changes::STATUS;
        watch(&model, mask | Changes::SESSIONS | Changes::PROJECTS, cx);
        Self {
            events: cx.new(|cx| EventBus::new(model.clone(), cx)),
            output: cx.new(|cx| OutputView::new(model.clone(), cx)),
            model,
            terminals,
            tall: None,
            tabs: ScrollHandle::new(),
            seen: None,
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

    fn terminal(&self, id: TerminalId, name: String, shown: bool) -> Div {
        let (show, close) = (self.terminals.clone(), self.terminals.clone());
        let open = keeps_focus(button(("terminal-tab", id.0), name, Look::Ghost, true))
            .h(px(26.))
            .pl_2p5()
            .pr_1()
            .rounded(px(RADIUS_BADGE))
            .when(shown, |b| b.text_color(COLOR_TEXT_PRIMARY))
            .on_click(move |_, window, cx| show.update(cx, |all, cx| all.show(id, window, cx)));
        let close = keeps_focus(icon_button(
            ("close-terminal", id.0),
            "close",
            t!(terminal.close),
            Look::Ghost,
            true,
        ))
        .size(px(20.))
        .mr_1()
        .rounded(px(RADIUS_BADGE))
        .on_click(move |_, _, cx| close.update(cx, |all, cx| all.close(id, cx)));
        let tab = div().flex_none().flex().items_center().rounded(px(RADIUS_BADGE));
        tab.when(shown, |d| d.bg(veil(0.13))).child(open).child(close)
    }

    fn tab(&self, tab: DockTab, shown: DockTab, alone: bool, model: &Model) -> AnyElement {
        let (id, name) = match tab {
            DockTab::Project => ("project-tab", t!(serving.title)),
            DockTab::Setup => ("setup-tab", t!(setup.title)),
            DockTab::Events => ("events-tab", t!(events.title)),
            DockTab::Terminal(id) => {
                let mut here = model.terminals_here();
                let number = here.find(|terminal| terminal.id == id).map_or(1, |t| t.number);
                let name = match model.terminals_here().count() {
                    1 => t!(terminal.title).into(),
                    _ => t!(terminal.numbered, n = number),
                };
                return self.terminal(id, name, tab == shown).into_any_element();
            }
        };
        if alone {
            return div().pl_2().font_weight(FontWeight::SEMIBOLD).child(name).into_any_element();
        }
        let model = self.model.clone();
        keeps_focus(button(id, name, Look::Ghost, true))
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

    fn yours(&self) -> Stateful<Div> {
        div()
            .id("yours")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(SMALL)
            .text_color(COLOR_TEXT_MUTED)
            .child(glyph("alert", 13., COLOR_TEXT_MUTED))
            .child(div().min_w_0().truncate().child(t!(terminal.yours)))
            .tooltip(|_, cx| tip_view(t!(terminal.about).into(), cx))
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
        if self.seen.replace(shown) != Some(shown)
            && let Some(at) = tabs.iter().position(|tab| *tab == shown)
        {
            self.tabs.scroll_to_item(at);
        }
        let alone = tabs.len() == 1;
        let bar = div()
            .id("dock-tabs")
            .overflow_x_scroll()
            .track_scroll(&self.tabs)
            .min_w(px(120.))
            .p_0p5()
            .flex()
            .gap_0p5()
            .rounded(px(RADIUS_PANEL_CONTROL));
        let bar = bar.when(!alone, |d| d.bg(veil(0.05)));
        let bar = bar.children(tabs.into_iter().map(|tab| self.tab(tab, shown, alone, model)));
        let more = model.owner_here().is_some().then(|| {
            let tip = [t!(terminal.new).into(), shortcut(&terminals::New, cx)].join("  ");
            keeps_focus(icon_button("new-terminal", "plus", t!(terminal.new), Look::Ghost, true))
                .size(px(26.))
                .tooltip(move |_, cx| tip_view(tip.clone().into(), cx))
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(terminals::New), cx);
                })
        });
        let about = match (shown, model.view) {
            (DockTab::Project, View::Session(session)) => {
                self.project(model, session).into_any_element()
            }
            (DockTab::Setup, _) => shown_task(model)
                .map_or_else(|| div().flex_1(), |task| self.setup(task))
                .into_any_element(),
            (DockTab::Terminal(_), _) => self.yours().into_any_element(),
            _ => div().flex_1().into_any_element(),
        };
        let whole = window.viewport_size().height;
        let most = (whole * MOST).min(whole - px(ABOVE));
        let tall = self.tall.unwrap_or(matches!(shown, DockTab::Terminal(_)));
        let height =
            if tall { px(TALL).min(most) } else { px(LAYOUT_BOTTOM_DOCK_HEIGHT_PX).min(most) };
        let resize = cx.listener(move |this, _, _, cx| {
            this.tall = Some(!tall);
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
            DockTab::Terminal(_) => match self.terminals.read(cx).shown(cx) {
                Some(view) => view.cached(fill).into_any_element(),
                None => div().into_any_element(),
            },
        };
        let (icon, label) = match tall {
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
                    .children(more)
                    .child(about)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .child(
                                keeps_focus(icon_button("tall", icon, label, Look::Ghost, true))
                                    .on_click(resize),
                            )
                            .child(
                                keeps_focus(dismiss("fold"))
                                    .on_click(move |_, _, cx| act(&target, cx, close)),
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
        Self { model, scroll: keep(UniformListScrollHandle::new(), Part::Interface, cx) }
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
            cx.processor(|this, range: Range<usize>, window, cx| {
                let tight = center_width(window) < TIGHT;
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
                            .h(LINE)
                            .w_full()
                            .px_4()
                            .flex()
                            .gap_3()
                            .whitespace_nowrap()
                            .text_color(COLOR_TEXT_MUTED)
                            .child(cell(64.).child(text::clock(event.at)))
                            .child(
                                cell(if tight { 130. } else { 180. })
                                    .text_color(COLOR_TEXT_PRIMARY)
                                    .children(about),
                            )
                            .child(
                                cell(92.)
                                    .font_family(sans())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color)
                                    .child(kind),
                            )
                            .when(!tight, |d| d.child(cell(100.).children(phase)))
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
