use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, MouseButton, StyleRefinement,
    Subscription, Task, Window, div, prelude::*, px,
};
use stardust_texts::t;

use super::{
    CloseWindow, Dismiss, FindFile, FocusNext, FocusPrevious, NewProject, NewSession, OpenPalette,
    OpenSignIn, ShowFiles, ShowGraph, ShowHome, ShowSettings, ShowWork, ToggleChanges,
    ToggleEvents, act,
    answer::Answers,
    dock::Dock,
    explorer::{self, Explorer, OpenFolder, Restaged, ShowInTree},
    file_view::{FileView, OpenFile, Touched, folder},
    home::Home,
    job::JobView,
    limits::Limits,
    manager::Manager,
    monitor::Monitor,
    palette::{Palette, Picked},
    project::ProjectView,
    session::SessionView,
    session_start::SessionStart,
    settings::SettingsView,
    sidebar::Sidebar,
    sign_in::{Outcome, SignIn},
    titlebar,
    tray::AttachFile,
    watch,
    welcome::Welcome,
    widgets::*,
    work::Work,
};
use crate::{
    attach::shown_name,
    client::Status,
    model::{Changes, Model, Notice, View},
    text::live,
    theme::*,
};

const FRAME: f32 = 8.;

const SHOWN_NAMES: usize = 5;

#[derive(Clone, Copy, PartialEq)]
enum Leaving {
    Asking,
    Saving,
}

pub struct Root {
    model: Entity<Model>,
    focus: FocusHandle,
    top: Entity<TopBar>,
    status: Entity<StatusBar>,
    sidebar: Entity<Sidebar>,
    welcome: Entity<Welcome>,
    home: Entity<Home>,
    work: Entity<Work>,
    job: Entity<JobView>,
    dock: Entity<Dock>,
    session: Entity<SessionView>,
    project: Entity<ProjectView>,
    settings: Entity<SettingsView>,
    files: Entity<FileView>,
    explorer: Entity<Explorer>,
    manager: Entity<Manager>,
    start: Entity<SessionStart>,
    palette: Option<(Entity<Palette>, Subscription)>,
    sign_in: Option<(Entity<SignIn>, Subscription)>,
    notice_timer: Task<()>,
    came_from: Option<FocusHandle>,
    leaving: Option<Leaving>,
    _focus_lost: Subscription,
}

impl Root {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::VIEW | Changes::STATUS | Changes::NOTICE, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::NOTICE) {
                this.expire_notice(model.read(cx).notice.clone(), cx);
            }
        })
        .detach();
        crate::frame::remember(window, cx, Self::stays);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let focus = this.focus.clone();
            window.focus(&focus, cx);
            window.defer(cx, |window, _| window.refresh());
        });
        let answers = Answers::default();
        let start = cx.new(|cx| SessionStart::new(model.clone(), window, cx));
        let files = cx.new(|cx| FileView::new(model.clone(), window, cx));
        let explorer = cx.new(|cx| Explorer::new(model.clone(), files.clone(), window, cx));
        cx.subscribe_in(&files, window, |this, _, _: &Touched, window, cx| this.saved(window, cx))
            .detach();
        cx.subscribe(&explorer, |_, _, _: &Restaged, cx| cx.notify()).detach();
        let manager = cx.new(|cx| Manager::new(model.clone(), window, cx));
        cx.observe(&manager, |_, _, cx| cx.notify()).detach();
        Self {
            focus,
            top: cx.new(|cx| TopBar::new(model.clone(), cx)),
            status: cx.new(|cx| StatusBar::new(model.clone(), cx)),
            sidebar: cx.new(|cx| Sidebar::new(model.clone(), manager.clone(), window, cx)),
            welcome: cx.new(|cx| Welcome::new(window, cx)),
            home: cx.new(|cx| Home::new(model.clone(), window, cx)),
            work: cx.new(|cx| Work::new(model.clone(), answers.clone(), cx)),
            job: cx.new(|cx| JobView::new(model.clone(), answers, window, cx)),
            dock: cx.new(|cx| Dock::new(model.clone(), cx)),
            session: cx.new(|cx| {
                SessionView::new(model.clone(), files.clone(), manager.clone(), window, cx)
            }),
            project: cx.new(|cx| ProjectView::new(model.clone(), cx)),
            settings: cx.new(|cx| SettingsView::new(model.clone(), cx)),
            files,
            explorer,
            manager,
            start,
            model,
            palette: None,
            sign_in: None,
            notice_timer: Task::ready(()),
            came_from: None,
            leaving: None,
            _focus_lost: focus_lost,
        }
    }

    fn expire_notice(&mut self, notice: Option<Notice>, cx: &mut Context<Self>) {
        self.notice_timer = match notice {
            Some(Notice { error: false, .. }) => cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(6)).await;
                let _ = this.update(cx, |this, cx| act(&this.model, cx, Model::dismiss_notice));
            }),
            _ => Task::ready(()),
        };
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.explorer.read(cx).root();
        let model = self.model.read(cx);
        let here = folder(model);
        let root = if model.viewing { files.or(here) } else { here.or(files) };
        let palette = cx.new(|cx| Palette::new(self.model.clone(), root, window, cx));
        let picked = cx.subscribe_in(&palette, window, |this, _, picked: &Picked, window, cx| {
            this.close_palette(window, cx);
            if let Some(action) = &picked.0 {
                window.dispatch_action(action.boxed_clone(), cx);
            }
        });
        self.palette = Some((palette, picked));
        cx.notify();
    }

    fn open_sign_in(&mut self, ask: &OpenSignIn, window: &mut Window, cx: &mut Context<Self>) {
        let sign_in = cx.new(|cx| SignIn::new(self.model.clone(), ask.0, cx));
        let backend = ask.0;
        let outcome =
            cx.subscribe_in(&sign_in, window, move |this, _, outcome, window, cx| match outcome {
                Outcome::Ready => {
                    act(&this.model, cx, |m| m.forget_usage(backend));
                    this.start.update(cx, |start, cx| start.read_models(cx));
                }
                Outcome::Closed => this.close_sign_in(window, cx),
            });
        self.sign_in = Some((sign_in, outcome));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn close_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sign_in = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_file(&mut self, ask: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let mine =
            matches!(model.view, View::Session(_)) && folder(model).as_ref() == Some(&ask.root);
        let beside = self.session.read(cx).room_beside(window).filter(|_| mine && !model.viewing);
        if !model.viewing && !self.files.read(cx).is_focused(window, cx) {
            self.came_from = window.focused(cx);
        }
        self.files.update(cx, |files, cx| files.open(ask, beside, window, cx));
    }

    fn stays(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let stays = !self.files.read(cx).unsaved().is_empty();
        if stays {
            self.close_palette(window, cx);
            self.leaving = Some(Leaving::Asking);
            window.focus(&self.focus, cx);
            cx.notify();
        }
        stays
    }

    fn save_and_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving = Some(Leaving::Saving);
        self.files.update(cx, |files, cx| files.save_all(window, cx));
        self.saved(window, cx);
        cx.notify();
    }

    fn saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving != Some(Leaving::Saving) || self.files.read(cx).is_saving() {
            return;
        }
        self.leaving = None;
        if self.files.read(cx).unsaved().is_empty() {
            return crate::frame::close(window);
        }
        self.files.update(cx, |files, cx| files.show_unsaved(window, cx));
        cx.notify();
    }

    fn farewell(&self, cx: &mut Context<Self>) -> Div {
        let names = self.files.read(cx).unsaved();
        let n = names.len();
        let mut shown = names.into_iter().take(SHOWN_NAMES).collect::<Vec<_>>().join(", ");
        if n > SHOWN_NAMES {
            shown.push('…');
        }
        let idle = self.leaving == Some(Leaving::Asking);
        floating()
            .w(px(520.))
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().child(t!(viewer.leaving, names = shown, n = n)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("stay", t!(common.cancel), Look::Ghost, idle).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.leaving = None;
                            cx.notify();
                        }),
                    ))
                    .child(
                        button("leave", t!(viewer.leave_anyway), Look::Soft, idle)
                            .on_click(|_, window, _| crate::frame::close(window)),
                    )
                    .child(
                        button(
                            "save-leave",
                            t!(viewer.save_and_leave),
                            Look::Solid(COLOR_ACCENT_CERENKOV),
                            idle,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.save_and_leave(window, cx)),
                        ),
                    ),
            )
    }

    fn attach_file(&mut self, ask: &AttachFile, _: &mut Window, cx: &mut Context<Self>) {
        let name = shown_name(&ask.0);
        let (added, text) = match self.model.read(cx).view {
            View::Session(_) => (
                self.session.update(cx, |session, cx| session.attach(ask.0.clone(), cx)),
                live!(attach.added, name = name),
            ),
            _ => (
                self.start.update(cx, |start, cx| start.attach(ask.0.clone(), cx)),
                live!(attach.added_to_new, name = name),
            ),
        };
        if added {
            act(&self.model, cx, |m| m.inform(text));
        }
    }

    fn new_session(&mut self, _: &NewSession, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let from = self.model.read(cx).view;
        let place = act(&self.model, cx, |m| m.place.take());
        act(&self.model, cx, |m| {
            m.read_backends();
            m.show(View::NewSession)
        });
        self.start.update(cx, |start, cx| match from {
            _ if place.is_some() => start.choose_worktree(place, window, cx),
            View::Project(id) => start.choose_project(id, window, cx),
            _ => start.enter(window, cx),
        });
    }

    fn new_project(&mut self, _: &NewProject, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.show(View::NewProject, cx);
        self.project.update(cx, |project, cx| project.focus(window, cx));
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving.take().is_some() {
            return cx.notify();
        }
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        if self.sign_in.is_some() {
            return self.close_sign_in(window, cx);
        }
        if self.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx))
            || self.manager.update(cx, |manager, cx| manager.withdraw(window, cx))
        {
            return;
        }
        let model = self.model.read(cx);
        let reading = self.files.read(cx).is_focused(window, cx);
        let idle = self.focus.is_focused(window);
        let beside = model.file_beside().is_some() && (reading || idle);
        if beside && model.notice.is_some() {
            return act(&self.model, cx, Model::dismiss_notice);
        }
        let leaving = beside || (model.viewing && model.notice.is_none());
        let focus = self.came_from.take_if(|_| leaving).unwrap_or_else(|| self.focus.clone());
        window.focus(&focus, cx);
        act(&self.model, cx, |m| match m.notice {
            Some(_) => m.dismiss_notice(),
            None if beside => m.close_beside(),
            None => m.back(),
        });
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| m.show(view));
    }

    fn banner(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let outdated = self.model.read(cx).status == Status::Outdated;
        let (color, text) = match &self.model.read(cx).status {
            Status::Online => return None,
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, t!(service.outdated_banner).to_owned()),
            Status::Connecting => (COLOR_ACCENT_CERENKOV, t!(service.connecting_banner).to_owned()),
            Status::Offline(reason) => {
                (COLOR_SEMANTIC_FAULT, t!(service.offline_banner, reason = reason))
            }
        };
        Some(
            div()
                .flex_none()
                .mx(px(FRAME))
                .mb(px(FRAME))
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .gap_2p5()
                .rounded(px(RADIUS_PANEL_CONTROL))
                .bg(fade(color, 0.12))
                .child(dot(color))
                .child(div().min_w_0().flex_1().child(text))
                .children(outdated.then(|| {
                    let model = self.model.clone();
                    let look = Look::Solid(COLOR_ACCENT_CERENKOV);
                    button("restart-service", t!(service.restart), look, true)
                        .flex_none()
                        .on_click(move |_, _, cx| act(&model, cx, Model::restart_service))
                })),
        )
    }

    fn notice(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let notice = self.model.read(cx).notice.clone()?;
        let model = self.model.clone();
        let close =
            dismiss("dismiss").on_click(move |_, _, cx| act(&model, cx, Model::dismiss_notice));
        let card = if notice.error {
            fault(&notice.text.to_string())
        } else {
            div()
                .py_1p5()
                .pl_3p5()
                .pr_1p5()
                .flex()
                .items_center()
                .gap_2p5()
                .child(glyph("check", 16., COLOR_SEMANTIC_VERIFIED))
                .child(div().min_w_0().line_clamp(5).child(notice.text.to_string()))
        };
        Some(
            div()
                .absolute()
                .bottom(px(LAYOUT_STATUS_BAR_HEIGHT_PX + 16.))
                .left_0()
                .right_0()
                .px_6()
                .flex()
                .justify_center()
                .child(
                    floating()
                        .occlude()
                        .max_w(px(640.))
                        .rounded(px(RADIUS_NODE_CARD))
                        .child(card.child(close)),
                ),
        )
    }

    fn overlay(
        &self,
        child: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        titlebar::rounded(div(), window)
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .occlude()
            .bg(fade(COLOR_SURFACE_VOID, 0.6))
            .flex()
            .justify_center()
            .items_start()
            .px_6()
            .pt(px(96.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| match this.palette.is_some() {
                    true => this.close_palette(window, cx),
                    false => {
                        this.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx));
                        this.manager.update(cx, |manager, cx| manager.withdraw(window, cx));
                    }
                }),
            )
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(child),
            )
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fill = || StyleRefinement::default().size_full();
        let Model { view, viewing, .. } = *self.model.read(cx);
        let center = match view {
            _ if viewing => {
                let side = div().flex_none().w(px(explorer::WIDTH)).h_full();
                div()
                    .size_full()
                    .flex()
                    .child(side.child(self.explorer.clone().cached(fill())))
                    .child(div().flex_1().min_w_0().child(
                        match self.explorer.read(cx).compared() {
                            Some(changes) => changes.cached(fill()).into_any_element(),
                            None => self.files.clone().cached(fill()).into_any_element(),
                        },
                    ))
                    .into_any_element()
            }
            View::Welcome => self.welcome.clone().cached(fill()).into_any_element(),
            View::Home => self.home.clone().cached(fill()).into_any_element(),
            View::Work => self.work.clone().cached(fill()).into_any_element(),
            View::Job(_) | View::Graph => self.job.clone().cached(fill()).into_any_element(),
            View::Session(_) => self.session.clone().cached(fill()).into_any_element(),
            View::Project(_) | View::NewProject => {
                self.project.clone().cached(fill()).into_any_element()
            }
            View::Settings => self.settings.clone().cached(fill()).into_any_element(),
            View::NewSession => self.start.clone().cached(fill()).into_any_element(),
        };
        let palette = self.palette.as_ref().map(|(p, _)| p.clone().into_any_element());
        let sign_in = self.sign_in.as_ref().map(|(s, _)| s.clone().into_any_element());
        let farewell = self.leaving.is_some().then(|| self.farewell(cx).into_any_element());
        let question = self.explorer.update(cx, |explorer, cx| explorer.asked(cx));
        let question = question.or(self.manager.update(cx, |manager, cx| manager.asked(cx)));
        let question = question.map(IntoElement::into_any_element);
        let modal =
            farewell.or(palette).or(sign_in).or(question).map(|p| self.overlay(p, window, cx));
        let row = |height: f32| div().h(px(height)).flex_none();
        let column = |width: f32| div().w(px(width)).flex_none().h_full();
        let content = div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::open_sign_in))
            .on_action(cx.listener(Self::open_file))
            .on_action(cx.listener(Self::attach_file))
            .on_action(cx.listener(Self::new_session))
            .on_action(cx.listener(Self::new_project))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                if !this.stays(window, cx) {
                    crate::frame::close(window);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowHome, _, cx| this.show(View::Home, cx)))
            .on_action(cx.listener(|this, _: &ShowWork, _, cx| this.show(View::Work, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                this.close_palette(window, cx);
                this.show(View::Settings, cx);
                this.settings.update(cx, |settings, cx| settings.enter(cx));
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.close_palette(window, cx);
                this.explorer.update(cx, |explorer, cx| explorer.enter(window, cx))
            }))
            .on_action(cx.listener(|this, _: &FindFile, window, cx| {
                this.close_palette(window, cx);
                this.explorer.update(cx, |explorer, cx| explorer.find_file(window, cx))
            }))
            .on_action(cx.listener(|this, ask: &OpenFolder, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.open_folder(ask, window, cx))
            }))
            .on_action(cx.listener(|this, ask: &ShowInTree, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.show_file(ask, window, cx))
            }))
            .on_action(cx.listener(|this, _: &ShowGraph, _, cx| this.show(View::Graph, cx)))
            .on_action(cx.listener(|this, _: &ToggleChanges, _, cx| {
                this.session.update(cx, |session, cx| session.toggle_changes(cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleEvents, _, cx| {
                this.dock.update(cx, |dock, cx| dock.toggle(cx))
            }))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(COLOR_SURFACE_VOID)
            .text_color(COLOR_TEXT_PRIMARY)
            .text_size(TEXT)
            .line_height(LINE)
            .font_family(sans())
            .map(|d| {
                if view == View::Welcome && !viewing {
                    return d.child(center);
                }
                d.child(row(LAYOUT_TITLEBAR_HEIGHT_PX).child(self.top.clone().cached(fill())))
                    .children(self.banner(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                column(LAYOUT_SIDEBAR_WIDTH_PX)
                                    .child(self.sidebar.clone().cached(fill())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pr(px(FRAME))
                                    .flex()
                                    .flex_col()
                                    .child(sheet().flex_1().min_h_0().child(center))
                                    .child(self.dock.clone()),
                            ),
                    )
                    .child(
                        row(LAYOUT_STATUS_BAR_HEIGHT_PX).child(self.status.clone().cached(fill())),
                    )
            })
            .children(self.notice(cx))
            .children(modal);
        titlebar::framed(content, window)
    }
}

pub fn sheet() -> Div {
    card().bg(COLOR_SURFACE_CHROME)
}

pub fn center_width(window: &Window) -> f32 {
    titlebar::inner_width(window) - LAYOUT_SIDEBAR_WIDTH_PX - FRAME - 2.
}

struct TopBar {
    model: Entity<Model>,
}

impl TopBar {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SYSTEM | Changes::STATUS, cx);
        Self { model }
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = titlebar::controls(window);
        let bar = titlebar::bar(window, cx);
        let model = self.model.read(cx);
        let (color, connection) = match model.status {
            Status::Online => (COLOR_SEMANTIC_VERIFIED, t!(service.online)),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, t!(service.connecting_short)),
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, t!(service.needs_restart)),
            Status::Offline(_) => (COLOR_SEMANTIC_FAULT, t!(service.offline)),
        };
        bar.size_full()
            .px_4()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .children(controls.map(|c| c.ml(px(-FRAME))))
                    .child(brand(20.))
                    .child(
                        div().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child("Stardust"),
                    ),
            )
            .child(
                button("palette", "", Look::Soft, true)
                    .occlude()
                    .aria_label(t!(nav.search_label))
                    .w(px(420.))
                    .flex_shrink(1.)
                    .min_w_0()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(COLOR_TEXT_MUTED)
                    .child(glyph("search", 15., COLOR_TEXT_MUTED))
                    .child(div().flex_1().min_w_0().truncate().child(t!(nav.search_hint)))
                    .child(keys("Ctrl K"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)),
            )
            .child(
                div().flex_1().flex().items_center().justify_end().child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_color(COLOR_TEXT_MUTED)
                        .child(dot(color))
                        .child(connection),
                ),
            )
    }
}

struct StatusBar {
    limits: Entity<Limits>,
    monitor: Entity<Monitor>,
}

impl StatusBar {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let limits = cx.new(|cx| Limits::new(model, cx));
        Self { limits, monitor: cx.new(|_| Monitor::default()) }
    }
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pl_2()
            .pr_2()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .text_color(COLOR_SYNTAX_COMMENT)
            .child(
                button("events", "", Look::Ghost, true)
                    .aria_label(t!(events.title))
                    .h(px(24.))
                    .px_2()
                    .rounded(px(RADIUS_BADGE))
                    .text_size(SMALL)
                    .child(glyph("activity", 14., COLOR_TEXT_MUTED))
                    .child(t!(events.title))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleEvents), cx)),
            )
            .child(div().flex_1())
            .child(self.limits.clone())
            .child(self.monitor.clone())
    }
}
