use gpui::{AnyElement, Context, Div, SharedString, Stateful, div, prelude::*};
use stardust_core::Backend;
use stardust_texts::t;

use super::{SettingsView, line, lines};
use crate::{
    model::Model,
    settings::Settings,
    text::{Live, live},
    theme::*,
    ui::{act, widgets::*},
    watching::{Found, PLACES, Place, Watching, find},
};

const WHOLE_H: f32 = 340.;

#[derive(Clone, Copy, PartialEq)]
enum Asking {
    On,
    Off,
}

struct Spot {
    place: &'static dyn Place,
    found: Result<Found, Live>,
}

pub struct WatchingState {
    all: Vec<Spot>,
    asking: Option<(Backend, Asking)>,
    texts: bool,
}

impl WatchingState {
    pub fn read() -> Self {
        let all = PLACES.map(|place| Spot { place, found: find(place) }).into();
        Self { all, asking: None, texts: Settings::load().watch_texts }
    }

    pub fn look_again(&mut self) {
        *self = Self { asking: self.asking, ..Self::read() };
    }
}

fn note(text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    div().text_size(SMALL).text_color(color).child(text.into())
}

fn warned(text: Div) -> Div {
    div().px_4().py_3().flex().items_center().gap_3().child(text.flex_1().min_w_0())
}

fn preview(added: Vec<String>, whole: bool) -> Stateful<Div> {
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
        .id("added")
        .when(whole, |d| d.max_h(px(WHOLE_H)).overflow_y_scroll())
        .font_family(mono())
        .text_size(SMALL)
        .p_3()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .bg(mix(COLOR_SURFACE_VOID, COLOR_SEMANTIC_VERIFIED, 0.06))
        .children(added.into_iter().map(line))
}

impl SettingsView {
    fn turn_watching(&mut self, found: &Found, on: bool, cx: &mut Context<Self>) {
        let agent = found.agent();
        match found.turn(on) {
            Ok(()) if on => {
                let agent = agent.label();
                let told = match found.note() {
                    Some(_) => live!(watching.to_approve, agent = agent),
                    None => live!(watching.turned_on),
                };
                act(&self.model, cx, |m| m.inform(told));
            }
            Ok(()) => act(&self.model, cx, |m| m.forget_watched(false, Some(agent))),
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
                m.forget_watched(true, None);
            }
        });
        cx.notify();
    }

    fn asked(&self, found: &Found, asking: Asking, cx: &mut Context<Self>) -> Div {
        let path = found.shown_path();
        let on = asking == Asking::On;
        let (text, foot) = match on {
            true => {
                let text = match found.whole() {
                    true => t!(watching.creates, path = path),
                    false => t!(watching.adds, path = path),
                };
                (text, t!(watching.removable).to_owned())
            }
            false => {
                let text = match found.whole() {
                    true => t!(watching.deletes, path = path),
                    false => t!(watching.removes, path = path),
                };
                (text, t!(watching.forgets, agent = found.agent().label()))
            }
        };
        let cancel = button("keep-watching", t!(common.cancel), Look::Ghost, true).on_click(
            cx.listener(|this, _, _, cx| {
                this.watching.asking = None;
                cx.notify();
            }),
        );
        let label = if on { t!(watching.add) } else { t!(watching.remove) };
        let go = button("turn-watching", label, Look::Solid(COLOR_ACCENT_CERENKOV), true).on_click(
            cx.listener({
                let found = found.clone();
                move |this, _, _, cx| this.turn_watching(&found, on, cx)
            }),
        );
        div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().child(text))
            .when(on, |d| {
                let note =
                    found.note().map(|text| note(text.to_string(), COLOR_SEMANTIC_CHECKPOINT));
                d.child(preview(found.added(), found.whole())).children(note)
            })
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

    fn watched_agent(&self, spot: &Spot, cx: &mut Context<Self>) -> Vec<Div> {
        let Spot { place, found } = spot;
        let backend = place.backend();
        let on = found.as_ref().is_ok_and(|found| found.watching != Watching::Off);
        let icon: AnyElement = match on {
            true => logo(backend, 18.),
            false => faded_logo(backend, 18.).into_any_element(),
        };
        let detail = t!(watching.detail, command = place.starts());
        let first = line(icon, backend.label(), detail);
        let found = match found {
            Ok(found) => found,
            Err(e) => {
                let text = note(e.to_string(), COLOR_SEMANTIC_FAULT);
                return vec![first, warned(text)];
            }
        };
        let options = [(true, t!(watching.on)), (false, t!(watching.off))];
        let mut all = vec![first.children(options.map(|(want, label)| {
            tab((backend.program(), want as usize), label, on == want).on_click(cx.listener(
                move |this, _, _, cx| {
                    let ask = if want { Asking::On } else { Asking::Off };
                    this.watching.asking = (want != on).then_some((backend, ask));
                    cx.notify();
                },
            ))
        }))];
        let asking = self.watching.asking.filter(|(of, _)| *of == backend);
        if found.watching == Watching::Stale && asking.is_none() {
            let text = note(t!(watching.stale), COLOR_SEMANTIC_CHECKPOINT);
            let id = ("again-watching", backend as usize);
            let again = button(id, t!(watching.again), Look::Soft, true);
            all.push(warned(text).child(again.on_click(cx.listener(move |this, _, _, cx| {
                this.watching.asking = Some((backend, Asking::On));
                cx.notify();
            }))));
        }
        let warnings = found.warnings.iter();
        all.extend(warnings.map(|w| warned(note(w.to_string(), COLOR_SEMANTIC_CHECKPOINT))));
        all.extend(asking.map(|(_, asking)| self.asked(found, asking, cx)));
        all
    }

    pub(super) fn watching(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.watching;
        let mut all: Vec<_> =
            state.all.iter().flat_map(|spot| self.watched_agent(spot, cx)).collect();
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
