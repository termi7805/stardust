//! Ventana: barra superior, zona central, paneles, barra de estado y capas emergentes.

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, MouseButton, StyleRefinement,
    Subscription, Task, Window, div, prelude::*, px,
};

use super::{
    Dismiss, FocusNext, FocusPrevious, NewJob, OpenPalette, ShowGraph, ShowHome, ShowWork,
    ToggleEvents, act,
    answer::Answers,
    dock::Dock,
    home::Home,
    job::JobView,
    new_job::{Finished, NewJobForm},
    palette::{Palette, Picked},
    sidebar::Sidebar,
    watch,
    widgets::*,
    work::Work,
};
use crate::{
    client::Status,
    model::{Changes, Model, Notice, View},
    text,
    theme::*,
};

const SIDEBAR_W: f32 = 232.;

pub struct Root {
    model: Entity<Model>,
    focus: FocusHandle,
    top: Entity<TopBar>,
    status: Entity<StatusBar>,
    sidebar: Entity<Sidebar>,
    home: Entity<Home>,
    work: Entity<Work>,
    job: Entity<JobView>,
    dock: Entity<Dock>,
    palette: Option<(Entity<Palette>, Subscription)>,
    /// Se conserva al salir de él: volver no pierde lo escrito.
    form: Option<(Entity<NewJobForm>, Subscription)>,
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
        Self {
            focus,
            top: cx.new(|cx| TopBar::new(model.clone(), cx)),
            status: cx.new(|cx| StatusBar::new(model.clone(), cx)),
            sidebar: cx.new(|cx| Sidebar::new(model.clone(), cx)),
            home: cx.new(|_| Home),
            work: cx.new(|cx| Work::new(model.clone(), answers.clone(), cx)),
            job: cx.new(|cx| JobView::new(model.clone(), answers, cx)),
            dock: cx.new(|cx| Dock::new(model.clone(), cx)),
            model,
            palette: None,
            form: None,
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

    fn new_job(&mut self, _: &NewJob, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if self.form.is_none() {
            let form = cx.new(|cx| NewJobForm::new(self.model.clone(), window, cx));
            let finished = cx.subscribe_in(&form, window, |this, _, _: &Finished, window, cx| {
                this.form = None;
                window.focus(&this.focus, cx);
                act(&this.model, cx, |m| {
                    if m.view == View::New {
                        m.show(View::Home)
                    }
                });
                cx.notify();
            });
            self.form = Some((form, finished));
        }
        act(&self.model, cx, |m| {
            m.read_backends();
            m.show(View::New)
        });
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
        let (color, text) = match &self.model.read(cx).status {
            Status::Online => return None,
            Status::Connecting => (COLOR_ACCENT_CERENKOV, "Conectando con stardustd…".to_owned()),
            Status::Offline(reason) => (
                COLOR_SEMANTIC_FAULT,
                format!("Sin conexión: {reason}. Reintentando; lo que ves puede estar anticuado."),
            ),
        };
        Some(
            div()
                .flex_none()
                .px_3()
                .py_1p5()
                .flex()
                .items_center()
                .gap_2()
                .bg(fade(color, 0.14))
                .border_b_1()
                .border_color(fade(color, 0.45))
                .child(dot(color))
                .child(div().min_w_0().flex_1().child(text)),
        )
    }

    fn notice(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let notice = self.model.read(cx).notice.clone()?;
        let color = if notice.error { COLOR_SEMANTIC_FAULT } else { COLOR_SEMANTIC_VERIFIED };
        let model = self.model.clone();
        Some(
            div()
                .absolute()
                .bottom(px(LAYOUT_STATUS_BAR_HEIGHT_PX + 12.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .max_w(px(640.))
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .rounded(px(RADIUS_PANEL_CONTROL))
                        .border_1()
                        .border_color(fade(color, 0.6))
                        .bg(COLOR_SURFACE_ELEVATED)
                        .shadow_lg()
                        .child(dot(color))
                        .child(div().min_w_0().line_clamp(5).child(notice.text))
                        .child(
                            button("dismiss", "Cerrar", Look::Ghost, true)
                                .on_click(move |_, _, cx| act(&model, cx, Model::dismiss_notice)),
                        ),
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
            .bg(fade(COLOR_SURFACE_VOID, 0.72))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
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
            View::Home => self.home.clone().cached(fill()).into_any_element(),
            View::Work => self.work.clone().cached(fill()).into_any_element(),
            View::Job(_) | View::Graph => self.job.clone().cached(fill()).into_any_element(),
            View::New => div()
                .size_full()
                .children(self.form.as_ref().map(|(form, _)| form.clone().cached(fill())))
                .into_any_element(),
        };
        let palette = self.palette.as_ref().map(|(p, _)| p.clone().into_any_element());
        let modal = palette.map(|p| self.overlay(p, cx));
        let row = |height: f32| div().h(px(height)).flex_none();
        let column = |width: f32| div().w(px(width)).flex_none().h_full();
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::new_job))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(|this, _: &ShowHome, _, cx| this.show(View::Home, cx)))
            .on_action(cx.listener(|this, _: &ShowWork, _, cx| this.show(View::Work, cx)))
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
            .line_height(px(18.))
            .font_family(sans())
            // La portada ocupa toda la ventana: sin barras ni avisos del daemon.
            .map(|d| {
                if view == View::Home {
                    return d.child(center);
                }
                d.child(row(LAYOUT_TITLEBAR_HEIGHT_PX).child(self.top.clone().cached(fill())))
                    .children(self.banner(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(column(SIDEBAR_W).child(self.sidebar.clone().cached(fill())))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().flex_1().min_h_0().child(center))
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

/// Ancho de la zona central.
pub fn center_width(window: &Window) -> f32 {
    f32::from(window.viewport_size().width) - SIDEBAR_W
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
        let (run_color, run_label) = if running {
            (COLOR_SEMANTIC_VERIFIED, "En marcha")
        } else {
            (COLOR_SEMANTIC_CHECKPOINT, "En pausa")
        };
        let (color, connection) = match model.status {
            Status::Online => (COLOR_SEMANTIC_VERIFIED, "Conectado"),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, "Conectando"),
            Status::Offline(_) => (COLOR_SEMANTIC_FAULT, "Sin conexión"),
        };
        let toggle = self.model.clone();
        div()
            .size_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(COLOR_SURFACE_CHROME)
            .border_b_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_BADGE))
                    .border_1()
                    .border_color(COLOR_BORDER_STRONG)
                    .bg(COLOR_SURFACE_ELEVATED)
                    .child(dot(COLOR_ACCENT_CERENKOV)),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Stardust"))
            .child(
                div().flex_1().flex().justify_center().min_w_0().child(
                    button("palette", "Buscar un job o una acción…", Look::Outline, true)
                        .w(px(400.))
                        .flex_shrink(1.)
                        .justify_between()
                        .bg(COLOR_SURFACE_PANEL)
                        .text_color(COLOR_TEXT_MUTED)
                        .child(div().font_family(mono()).child("Ctrl K"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenPalette), cx)
                        }),
                ),
            )
            .child(
                button("running", "", Look::Outline, online)
                    .aria_label(if running { "Pausar" } else { "Reanudar" })
                    .child(dot(run_color))
                    .child(div().text_color(run_color).child(run_label))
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
        watch(&model, Changes::SYSTEM | Changes::MEMORY, cx);
        Self { model }
    }
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let system = self.model.read(cx).system.map(|s| {
            let free = text::gigabytes(s.available_mb);
            let ram = format!("RAM libre {free} de {}", text::gigabytes(s.total_mb));
            (format!("Agentes activos {} de {}", s.running_nodes, s.max_running), ram)
        });
        div()
            .size_full()
            .px_3()
            .flex()
            .items_center()
            .gap_4()
            .bg(COLOR_SURFACE_CHROME)
            .border_t_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .text_color(COLOR_SYNTAX_COMMENT)
            .child(
                button("events", "Eventos", Look::Ghost, true)
                    .h(px(22.))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleEvents), cx)),
            )
            .child(div().flex_1())
            .when_some(system, |d, (agents, ram)| d.child(agents).child(ram))
    }
}
