use gpui::{
    Context, Div, Entity, FontWeight, MouseButton, Window, anchored, deferred, div, point,
    prelude::*, px,
};
use stardust_core::{Backend, Billing, UsageNote};
use stardust_texts::t;

use super::{
    OpenSignIn, accounts, act,
    monitor::{gauge, tone},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Meter, Model, View},
    text,
    theme::*,
};

pub struct Limits {
    model: Entity<Model>,
    open: bool,
}

impl Limits {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::USAGE | Changes::VIEW | Changes::SESSIONS | Changes::STATUS, cx);
        Self { model, open: false }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        if self.open {
            act(&self.model, cx, Model::look_at_usage);
        }
        cx.notify();
    }

    fn panel(&self, cx: &Context<Self>) -> Div {
        let model = self.model.read(cx);
        let shown: Vec<_> = Backend::ALL
            .into_iter()
            .filter(|b| model.problem(*b).is_none_or(|p| p.needs_sign_in()))
            .collect();
        let known = model.backends.is_some();
        let reading = shown.iter().any(|b| model.usage.get(b).is_some_and(|m| m.reading));
        let target = self.model.clone();
        let refresh =
            icon_button("refresh-usage", "refresh", t!(usage.refresh), Look::Ghost, !reading)
                .size(px(24.))
                .on_click(move |_, _, cx| act(&target, cx, Model::refresh_usage));
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t!(usage.title)))
            .child(refresh);
        let list = div()
            .id("usage-list")
            .max_h(px(480.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .when(!known, |d| d.child(muted().child(t!(usage.reading))))
            .when(known && shown.is_empty(), |d| d.child(muted().child(t!(usage.nobody))))
            .children(shown.into_iter().filter(|_| known).enumerate().map(|(ix, backend)| {
                provider(backend, model)
                    .when(ix > 0, |d| d.pt_4().border_t_1().border_color(COLOR_BORDER_SUBTLE))
            }));
        floating()
            .occlude()
            .w(px(340.))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(COLOR_TEXT_PRIMARY)
            .child(title)
            .child(list)
    }
}

fn provider(backend: Backend, model: &Model) -> Div {
    let meter = model.usage.get(&backend);
    let read = meter.and_then(|meter| meter.read.as_ref());
    let signed_out = model.problem(backend).is_some();
    let about = read.filter(|_| !signed_out).map(|read| {
        let paid = (read.usage.billing == Billing::ApiKey).then(|| t!(usage.key).to_owned());
        let parts = [paid.or_else(|| read.usage.plan.clone()), Some(text::ago(read.at))];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    });
    let head = div()
        .flex()
        .items_center()
        .gap_2()
        .child(logo(backend, 16.))
        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(backend.label()))
        .children(about.map(|about| muted().min_w_0().truncate().text_size(SMALL).child(about)));
    let base = div().flex().flex_col().gap_2p5().child(head);
    if signed_out {
        let login = accounts::tool(backend).map(|_| {
            let look = Look::Solid(COLOR_ACCENT_CERENKOV);
            button(("usage-login", backend as usize), t!(account.login), look, true).on_click(
                move |_, window, cx| window.dispatch_action(Box::new(OpenSignIn(backend)), cx),
            )
        });
        return base
            .child(muted().child(t!(usage.signed_out)))
            .children(login.map(|login| div().flex().child(login)));
    }
    let small = |text: String| muted().text_size(SMALL).child(text);
    base.children(read.map(|read| windows(read, small))).children(meter.and_then(|meter| {
        match (&meter.error, meter.reading) {
            (_, true) if meter.read.is_none() => Some(small(t!(usage.reading).into())),
            (Some(error), false) => Some(small(error.to_string())),
            _ => None,
        }
    }))
}

fn windows(read: &stardust_core::UsageRead, small: impl Fn(String) -> Div) -> Div {
    let usage = &read.usage;
    let now = text::now_ms();
    let old = now.saturating_sub(read.at) > OLD_MS;
    let gauges = usage.windows.iter().map(|window| {
        let used = window.used_at(now / 1000);
        let share = f32::from(used.unwrap_or(0).min(100)) / 100.;
        let left = window.resets_at.and_then(|at| text::left(at.checked_sub(now / 1000)?));
        let used = used.map_or_else(|| "—".into(), |used| format!("{used} %"));
        let value = match left {
            Some(left) => format!("{used} · {}", t!(usage.resets, left = left)),
            None => used,
        };
        let name = match &window.scope {
            Some(scope) => format!("{} · {scope}", text::period(window.minutes)),
            None => text::period(window.minutes),
        };
        gauge(name, value, share)
    });
    let note = match usage.note {
        Some(UsageNote::NotTold) => Some(t!(usage.not_told)),
        Some(UsageNote::Outdated) => Some(t!(usage.outdated)),
        Some(UsageNote::Unread) => Some(t!(usage.unread)),
        Some(UsageNote::Blocked) => Some(t!(usage.blocked)),
        None if usage.billing == Billing::Credits => Some(t!(usage.credits)),
        None if usage.billing == Billing::ApiKey => Some(t!(usage.key_pays)),
        None if usage.windows.is_empty() => Some(t!(usage.not_told)),
        None => None,
    };
    div()
        .flex()
        .flex_col()
        .gap_2p5()
        .when(old, |d| d.opacity(0.6))
        .children(gauges)
        .children(note.map(|note| small(note.into())))
}

const OLD_MS: u64 = 60 * 60 * 1000;

fn preview(model: &Model) -> Option<(Backend, Option<u16>, bool)> {
    let View::Session(id) = model.view else { return None };
    let session = model.session(id)?;
    let backend = session.engine.backend;
    let name = session.model.as_deref().or(session.engine.model.as_deref());
    let now = text::now_ms();
    let read = model.usage.get(&backend).and_then(|Meter { read, .. }| read.as_ref());
    let used = read.and_then(|read| read.usage.tightest(name, now / 1000));
    Some((backend, used, read.is_some_and(|read| now.saturating_sub(read.at) > OLD_MS)))
}

impl Render for Limits {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = window.viewport_size();
        let preview = preview(self.model.read(cx));
        let (icon, label, color, old) = match preview {
            Some((backend, used, old)) => {
                let color = match used {
                    Some(used) if used >= 75 => tone(f32::from(used) / 100.),
                    _ => COLOR_TEXT_MUTED,
                };
                let label =
                    used.map_or_else(|| t!(usage.title).into(), |used| t!(usage.used, used = used));
                (logo(backend, 14.), label, color, old)
            }
            None => {
                let icon = glyph("usage", 14., COLOR_TEXT_MUTED).into_any_element();
                (icon, t!(usage.title).into(), COLOR_TEXT_MUTED, false)
            }
        };
        let spoken = match preview {
            Some((backend, Some(used), _)) => {
                t!(usage.spoken, tool = backend.label(), used = used)
            }
            _ => t!(usage.title).to_owned(),
        };
        let panel = self.open.then(|| self.panel(cx));
        div()
            .relative()
            .child(
                button("usage", "", Look::Ghost, true)
                    .aria_label(spoken)
                    .h(px(24.))
                    .px_2()
                    .rounded(px(RADIUS_BADGE))
                    .text_size(SMALL)
                    .text_color(color)
                    .when(self.open, |b| b.bg(veil(0.09)))
                    .child(icon)
                    .child(div().when(old, |d| d.opacity(0.6)).child(label))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .children(panel.map(|panel| {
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
                        .child(deferred(panel).with_priority(1)),
                )
            }))
    }
}
