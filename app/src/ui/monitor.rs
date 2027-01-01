use std::time::Duration;

use gpui::{
    AsyncApp, Context, Div, Entity, FontWeight, MouseButton, Rgba, Task, WeakEntity, Window,
    anchored, deferred, div, point, prelude::*, relative,
};
use stardust_texts::t;

use super::widgets::*;
use crate::{
    model::Model,
    text::gigabytes,
    theme::*,
    usage::{Meter, Usage},
};

const FIRST: Duration = Duration::from_millis(300);
const EVERY: Duration = Duration::from_secs(1);
const UNKNOWN: &str = "—";

pub struct Monitor {
    model: Entity<Model>,
    open: Option<(Shown, Task<()>)>,
}

#[derive(Clone, Copy)]
enum Shown {
    Reading,
    Read(Option<Usage>),
}

impl Monitor {
    pub fn new(model: Entity<Model>) -> Self {
        Self { model, open: None }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = match self.open.take() {
            Some(_) => None,
            None => Some((Shown::Reading, cx.spawn(async |this, cx| watch(this, cx).await))),
        };
        cx.notify();
    }
}

async fn watch(monitor: WeakEntity<Monitor>, cx: &mut AsyncApp) {
    let mut meter = Meter::default();
    let mut wait = FIRST;
    loop {
        let service = monitor.read_with(cx, |this, cx| this.model.read(cx).service());
        let Ok(service) = service else { return };
        let read = cx.background_spawn(async move {
            let usage = meter.read(service);
            (meter, usage)
        });
        let (back, usage) = read.await;
        meter = back;
        let shown = monitor.update(cx, |this, cx| {
            this.open.iter_mut().for_each(|(shown, _)| *shown = Shown::Read(usage));
            cx.notify();
        });
        if shown.is_err() {
            return;
        }
        cx.background_executor().timer(wait).await;
        wait = EVERY;
    }
}

fn percent(share: Option<f32>) -> String {
    share.map_or_else(|| UNKNOWN.into(), |s| format!("{:.0} %", s * 100.))
}

pub fn tone(share: f32) -> Rgba {
    match share {
        s if s >= 0.9 => COLOR_SEMANTIC_FAULT,
        s if s >= 0.75 => COLOR_SEMANTIC_CHECKPOINT,
        _ => COLOR_ACCENT_CERENKOV,
    }
}

fn line(name: impl IntoElement, value: String) -> Div {
    div()
        .flex()
        .justify_between()
        .gap_4()
        .child(div().text_color(COLOR_TEXT_MUTED).child(name))
        .child(div().font_weight(FontWeight::MEDIUM).child(value))
}

pub fn gauge(name: impl IntoElement, value: String, share: f32) -> Div {
    let fill = div().h_full().w(relative(share)).rounded_full().bg(tone(share));
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(line(name, value))
        .child(div().h(px(6.)).rounded_full().overflow_hidden().bg(veil(0.12)).child(fill))
}

fn size(mb: Option<u64>) -> String {
    mb.map_or_else(|| UNKNOWN.into(), gigabytes)
}

fn panel(shown: Shown) -> Div {
    let panel = floating()
        .occlude()
        .w(px(280.))
        .p_4()
        .flex()
        .flex_col()
        .gap_3p5()
        .text_size(TEXT)
        .line_height(LINE)
        .text_color(COLOR_TEXT_PRIMARY);
    let usage = match shown {
        Shown::Reading => Usage::default(),
        Shown::Read(Some(usage)) => usage,
        Shown::Read(None) => return panel.child(t!(monitor.unread)),
    };
    let Usage { cpu, used_mb, total_mb, agents_cpu, agents_mb } = usage;
    let ram = match total_mb {
        0 => UNKNOWN.into(),
        _ => t!(monitor.of, used = gigabytes(used_mb), total = gigabytes(total_mb)),
    };
    let agents = format!("{} · {}", percent(agents_cpu), size(agents_mb));
    panel
        .child(gauge(t!(monitor.cpu), percent(cpu), cpu.unwrap_or(0.)))
        .child(gauge(t!(monitor.ram), ram, used_mb as f32 / total_mb.max(1) as f32))
        .child(
            line(t!(monitor.agents), agents).pt_3().border_t_1().border_color(COLOR_BORDER_SUBTLE),
        )
}

impl Render for Monitor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.open.as_ref().map(|(shown, _)| *shown);
        let screen = window.viewport_size();
        div()
            .relative()
            .child(
                button("monitor", "", Look::Ghost, true)
                    .aria_label(t!(monitor.title))
                    .h(px(24.))
                    .px_2()
                    .rounded(px(RADIUS_BADGE))
                    .text_size(SMALL)
                    .when(shown.is_some(), |b| b.bg(veil(0.09)).text_color(COLOR_TEXT_PRIMARY))
                    .child(glyph("monitor", 14., COLOR_TEXT_MUTED))
                    .child(t!(monitor.title))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .children(shown.map(|shown| {
                let away = div().w(screen.width).h(screen.height).occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(cx);
                    }),
                );
                div().child(deferred(anchored().position(point(px(0.), px(0.))).child(away))).child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom(px(32.))
                        .child(deferred(panel(shown)).with_priority(1)),
                )
            }))
    }
}
