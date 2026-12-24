//! Ventana: barra superior, zona central, paneles, barra de estado y capas emergentes.

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, MouseButton, StyleRefinement,
    Subscription, Task, Window, div, prelude::*, px, svg,
};

use super::{
    Dismiss, FocusNext, FocusPrevious, NewProject, NewSession, OpenPalette, ShowGraph, ShowHome,
    ShowSettings, ShowWork, ToggleEvents, act,
    answer::Answers,
    dock::Dock,
    home::Home,
    job::JobView,
    palette::{Palette, Picked},
    project::ProjectView,
    session::SessionView,
    session_start::SessionStart,
    settings::SettingsView,
    sidebar::Sidebar,
    watch,
    welcome::Welcome,
    widgets::*,
    work::Work,
};
use crate::{
    client::Status,
    model::{Changes, Model, Notice, View},
    text,
    theme::*,
};

/// Marco que se ve alrededor de la hoja central.
const FRAME: f32 = 8.;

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
    /// Se conserva al salir: volver no pierde lo escrito.
    settings: Entity<SettingsView>,
    start: Entity<SessionStart>,
    palette: Option<(Entity<Palette>, Subscription)>,
    notice_timer: Task<()>,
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
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Al desaparecer un botón enfocado, los atajos deben seguir funcionando.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let focus = this.focus.clone();
            window.focus(&focus, cx);
            // GPUI no repinta por esto, y sin repintar no avisaría de la siguiente pérdida.
            window.defer(cx, |window, _| window.refresh());
        });
        let answers = Answers::default();
        let start = cx.new(|cx| SessionStart::new(model.clone(), cx));
        Self {
            focus,
            top: cx.new(|cx| TopBar::new(model.clone(), cx)),
            status: cx.new(|cx| StatusBar::new(model.clone(), cx)),
            sidebar: cx.new(|cx| Sidebar::new(model.clone(), cx)),
            welcome: cx.new(|_| Welcome),
            home: cx.new(|cx| Home::new(model.clone(), cx)),
            work: cx.new(|cx| Work::new(model.clone(), answers.clone(), cx)),
            job: cx.new(|cx| JobView::new(model.clone(), answers, cx)),
            dock: cx.new(|cx| Dock::new(model.clone(), cx)),
            session: cx.new(|cx| SessionView::new(model.clone(), window, cx)),
            project: cx.new(|cx| ProjectView::new(model.clone(), cx)),
            settings: cx.new(|cx| SettingsView::new(model.clone(), cx)),
            start,
            model,
            palette: None,
            notice_timer: Task::ready(()),
            _focus_lost: focus_lost,
        }
    }

    /// Los avisos se quitan solos; los errores esperan a que alguien los lea.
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
        let palette = cx.new(|cx| Palette::new(self.model.clone(), window, cx));
        let picked = cx.subscribe_in(&palette, window, |this, _, picked: &Picked, window, cx| {
            this.close_palette(window, cx);
            if let Some(action) = &picked.0 {
                window.dispatch_action(action.boxed_clone(), cx);
            }
        });
        self.palette = Some((palette, picked));
        cx.notify();
    }

    fn new_session(&mut self, _: &NewSession, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let from = self.model.read(cx).view;
        act(&self.model, cx, |m| {
            m.read_backends();
            m.show(View::NewSession)
        });
        self.start.update(cx, |start, cx| match from {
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
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        window.focus(&self.focus, cx);
        act(&self.model, cx, |m| if m.notice.is_some() { m.dismiss_notice() } else { m.back() });
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| m.show(view));
    }

    fn banner(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let outdated = self.model.read(cx).status == Status::Outdated;
        let (color, text) = match &self.model.read(cx).status {
            Status::Online => return None,
            Status::Outdated => (
                COLOR_SEMANTIC_CHECKPOINT,
                "La app se ha actualizado, pero el servicio sigue siendo el anterior. Al \
                 reiniciarlo se detienen los agentes que estén trabajando; las conversaciones se \
                 conservan."
                    .to_owned(),
            ),
            Status::Connecting => (COLOR_ACCENT_CERENKOV, "Conectando con stardustd…".to_owned()),
            Status::Offline(reason) => (
                COLOR_SEMANTIC_FAULT,
                format!("Sin conexión: {reason}. Reintentando; lo que ves puede estar anticuado."),
            ),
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
                    button("restart-service", "Reiniciar servicio", look, true)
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
            fault(&notice.text)
        } else {
            div()
                .py_1p5()
                .pl_3p5()
                .pr_1p5()
                .flex()
                .items_center()
                .gap_2p5()
                .child(glyph("check", 16., COLOR_SEMANTIC_VERIFIED))
                .child(div().min_w_0().line_clamp(5).child(notice.text))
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

    /// Fondo oscuro que cierra la capa al pulsar fuera de ella.
    fn overlay(&self, child: AnyElement, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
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
                cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
            )
            .child(
                // Los clics de dentro no cierran.
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(child),
            )
    }
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fill = || StyleRefinement::default().size_full();
        let view = self.model.read(cx).view;
        let center = match view {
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
        let modal = palette.map(|p| self.overlay(p, cx));
        let row = |height: f32| div().h(px(height)).flex_none();
        let column = |width: f32| div().w(px(width)).flex_none().h_full();
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::new_session))
            .on_action(cx.listener(Self::new_project))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(|this, _: &ShowHome, _, cx| this.show(View::Home, cx)))
            .on_action(cx.listener(|this, _: &ShowWork, _, cx| this.show(View::Work, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                this.close_palette(window, cx);
                this.show(View::Settings, cx);
                this.settings.update(cx, |settings, cx| settings.enter(cx));
            }))
            .on_action(cx.listener(|this, _: &ShowGraph, _, cx| this.show(View::Graph, cx)))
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
            // La bienvenida ocupa toda la ventana: sin barras ni avisos del daemon.
            .map(|d| {
                if view == View::Welcome {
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
            .children(modal)
    }
}

/// Hoja sobre el marco de la ventana: la zona central y el panel de eventos.
pub fn sheet() -> Div {
    card().bg(COLOR_SURFACE_CHROME)
}

/// Ancho de la zona central, sin el borde de la hoja.
pub fn center_width(window: &Window) -> f32 {
    f32::from(window.viewport_size().width) - LAYOUT_SIDEBAR_WIDTH_PX - FRAME - 2.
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let online = model.online();
        let running = model.system.is_some_and(|s| s.running);
        let (run_icon, run_color, run_label) = if running {
            ("pause", COLOR_TEXT_MUTED, "En marcha")
        } else {
            ("play", COLOR_SEMANTIC_CHECKPOINT, "En pausa")
        };
        let (color, connection) = match model.status {
            Status::Online => (COLOR_SEMANTIC_VERIFIED, "Conectado"),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, "Conectando"),
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, "Falta reiniciar"),
            Status::Offline(_) => (COLOR_SEMANTIC_FAULT, "Sin conexión"),
        };
        let toggle = self.model.clone();
        div()
            .size_full()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .child(svg().path("dust").size(px(20.)).flex_none().text_color(COLOR_ACCENT_CERENKOV))
            .child(div().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child("Stardust"))
            .child(
                div().flex_1().flex().justify_center().min_w_0().child(
                    button("palette", "", Look::Soft, true)
                        .aria_label("Buscar un proyecto, una sesión o una acción")
                        .w(px(420.))
                        .flex_shrink(1.)
                        .min_w_0()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(COLOR_TEXT_MUTED)
                        .child(glyph("search", 15., COLOR_TEXT_MUTED))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child("Buscar un proyecto, una sesión o una acción…"),
                        )
                        .child(keys("Ctrl K"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenPalette), cx)
                        }),
                ),
            )
            .child(
                button("running", "", Look::Soft, online)
                    .aria_label(if running { "Pausar" } else { "Reanudar" })
                    .child(glyph(run_icon, 15., run_color))
                    .child(run_label)
                    .on_click(move |_, _, cx| act(&toggle, cx, Model::toggle_running)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_color(COLOR_TEXT_MUTED)
                    .child(dot(color))
                    .child(connection),
            )
    }
}

struct StatusBar {
    model: Entity<Model>,
}

impl StatusBar {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SYSTEM | Changes::MEMORY | Changes::SESSIONS, cx);
        Self { model }
    }
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let working = model.agents_working();
        let system = model.system.map(|s| {
            let free = text::gigabytes(s.available_mb);
            let ram = format!("RAM libre {free} de {}", text::gigabytes(s.total_mb));
            (format!("Agentes trabajando: {}", working), ram)
        });
        div()
            .size_full()
            .pl_2()
            .pr_4()
            .flex()
            .items_center()
            .gap_4()
            .text_size(SMALL)
            .text_color(COLOR_SYNTAX_COMMENT)
            .child(
                button("events", "", Look::Ghost, true)
                    .aria_label("Eventos")
                    .h(px(24.))
                    .px_2()
                    .rounded(px(RADIUS_BADGE))
                    .text_size(SMALL)
                    .child(glyph("activity", 14., COLOR_TEXT_MUTED))
                    .child("Eventos")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleEvents), cx)),
            )
            .child(div().flex_1())
            .when_some(system, |d, (agents, ram)| d.child(agents).child(ram))
    }
}
