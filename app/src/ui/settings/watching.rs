use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*};
use stardust_core::Backend;
use stardust_texts::t;

use super::{SettingsView, line, lines};
use crate::{
    model::Model,
    settings::Settings,
    text::{Live, live},
    theme::*,
    ui::{act, widgets::*},
    watching::{Found, Watching, find},
};

#[derive(Clone, Copy, PartialEq)]
enum Asking {
    On,
    Off,
}

pub struct WatchingState {
    found: Result<Found, Live>,
    asking: Option<Asking>,
    texts: bool,
}

impl WatchingState {
    pub fn read() -> Self {
        Self { found: find(), asking: None, texts: Settings::load().watch_texts }
    }
}

fn note(text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    div().text_size(SMALL).text_color(color).child(text.into())
}

fn preview(added: Vec<String>) -> Div {
    let line = |line: String| {
        let depth = line.len() - line.trim_start().len();
        div()
            .flex()
            .gap_2()
            .child(div().flex_none().text_color(COLOR_SEMANTIC_VERIFIED).child("+"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(depth as f32 * 7.))
                    .child(line.trim_start().to_owned()),
            )
    };
    div()
        .font_family(mono())
        .text_size(SMALL)
        .p_3()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .bg(mix(COLOR_SURFACE_VOID, COLOR_SEMANTIC_VERIFIED, 0.06))
        .children(added.into_iter().map(line))
}

impl SettingsView {
    fn turn_watching(&mut self, on: bool, cx: &mut Context<Self>) {
        let Ok(found) = &self.watching.found else { return };
        match found.turn(on) {
            Ok(()) if on => act(&self.model, cx, |m| m.inform(live!(watching.turned_on))),
            Ok(()) => act(&self.model, cx, |m| m.forget_watched(false)),
            Err(e) => act(&self.model, cx, |m: &mut Model| m.fail(e)),
        };
        self.watching = WatchingState::read();
        cx.notify();
    }

    fn show_texts(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.watching.texts = shown;
        self.save(Settings { watch_texts: shown, ..Settings::load() }, cx);
        act(&self.model, cx, |m| {
            m.watch_texts = shown;
            if !shown {
                m.forget_watched(true);
            }
        });
        cx.notify();
    }

    fn asked(&self, found: &Found, asking: Asking, cx: &mut Context<Self>) -> Div {
        let path = found.shown_path();
        let on = asking == Asking::On;
        let (text, foot) = match on {
            true => (t!(watching.adds, path = path), t!(watching.removable)),
            false => (t!(watching.removes, path = path), t!(watching.forgets)),
        };
        let cancel = button("keep-watching", t!(common.cancel), Look::Ghost, true).on_click(
            cx.listener(|this, _, _, cx| {
                this.watching.asking = None;
                cx.notify();
            }),
        );
        let label = if on { t!(watching.add) } else { t!(watching.remove) };
        let go = button("turn-watching", label, Look::Solid(COLOR_ACCENT_CERENKOV), true)
            .on_click(cx.listener(move |this, _, _, cx| this.turn_watching(on, cx)));
        div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().child(text))
            .when(on, |d| d.child(preview(found.added())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(note(foot, COLOR_TEXT_MUTED).flex_1().min_w_0())
                    .child(cancel)
                    .child(go),
            )
    }

    pub(super) fn watching(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.watching;
        let on = state.found.as_ref().is_ok_and(|found| found.watching != Watching::Off);
        let icon: AnyElement = match on {
            true => logo(Backend::Claude, 18.),
            false => faded_logo(Backend::Claude, 18.).into_any_element(),
        };
        let first = line(icon, t!(watching.name), t!(watching.detail).to_owned());
        let first = match &state.found {
            Ok(_) => {
                let options = [(true, t!(watching.on)), (false, t!(watching.off))];
                first.children(options.map(|(want, label)| {
                    tab(("watching", want as usize), label, on == want).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let ask = if want { Asking::On } else { Asking::Off };
                            this.watching.asking = (want != on).then_some(ask);
                            cx.notify();
                        },
                    ))
                }))
            }
            Err(_) => first,
        };
        let mut all = vec![first];
        let warned =
            |text: AnyElement| div().px_4().py_3().flex().items_center().gap_3().child(text);
        match &state.found {
            Ok(found) => {
                if found.watching == Watching::Stale && state.asking.is_none() {
                    let text =
                        note(t!(watching.stale), COLOR_SEMANTIC_CHECKPOINT).flex_1().min_w_0();
                    let again = button("again-watching", t!(watching.again), Look::Soft, true);
                    all.push(warned(text.into_any_element()).child(again.on_click(cx.listener(
                        |this, _, _, cx| {
                            this.watching.asking = Some(Asking::On);
                            cx.notify();
                        },
                    ))));
                }
                if found.muted {
                    let text = t!(watching.muted, path = found.shown_path());
                    all.push(warned(note(text, COLOR_SEMANTIC_CHECKPOINT).into_any_element()));
                }
                all.extend(state.asking.map(|asking| self.asked(found, asking, cx)));
            }
            Err(e) => {
                let text = note(e.to_string(), COLOR_SEMANTIC_FAULT);
                all.push(warned(text.into_any_element()));
            }
        }
        let detail = match state.texts {
            true => t!(watching.texts_shown),
            false => t!(watching.texts_hidden),
        };
        let icon = glyph("text", 18., COLOR_TEXT_MUTED).into_any_element();
        let options = [(false, t!(watching.hidden)), (true, t!(watching.visible))];
        let texts = line(icon, t!(watching.texts), detail.to_owned());
        all.push(texts.children(options.map(|(shown, label)| {
            tab(("watched-texts", shown as usize), label, state.texts == shown)
                .on_click(cx.listener(move |this, _, _, cx| this.show_texts(shown, cx)))
        })));
        lines(all)
    }
}
