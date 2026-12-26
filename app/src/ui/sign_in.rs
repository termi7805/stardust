use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter,
    Focusable, FontWeight, SharedString, Task, Transformation, Window, div, percentage, prelude::*,
    px, svg,
};
use stardust_core::Backend;
use stardust_texts::t;

use super::{Confirm, accounts, input::TextInput, widgets::*};
use crate::{
    agent::agent,
    launch,
    model::Model,
    sign_in::{Output, Process, Seen, host, returns_alone},
    text::{Live, live},
    theme::*,
};

const WIDTH: f32 = 480.;
const SLOW: Duration = Duration::from_secs(20);
const LIMIT: Duration = Duration::from_secs(15 * 60);

pub enum Outcome {
    Ready,
    Closed,
}

enum Stage {
    Working,
    Saving,
    Ready,
    Failed(Live),
}

pub struct SignIn {
    model: Entity<Model>,
    backend: Backend,
    with_code: bool,
    stage: Stage,
    seen: Seen,
    process: Option<Process>,
    code: Entity<TextInput>,
    typing: bool,
    opened: bool,
    sent: bool,
    slow: bool,
    focused: bool,
    copied: Option<&'static str>,
    follow: Task<()>,
    patience: Task<()>,
}

impl EventEmitter<Outcome> for SignIn {}

impl SignIn {
    pub fn new(model: Entity<Model>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            model,
            backend,
            with_code: false,
            stage: Stage::Working,
            seen: Seen::default(),
            process: None,
            code: cx.new(|cx| TextInput::new(|| t!(sign_in.code_hint), 1, cx).secret()),
            typing: false,
            opened: false,
            sent: false,
            slow: false,
            focused: false,
            copied: None,
            follow: Task::ready(()),
            patience: Task::ready(()),
        };
        this.start(false, cx);
        this
    }

    fn start(&mut self, with_code: bool, cx: &mut Context<Self>) {
        self.stop(cx);
        (self.with_code, self.stage, self.seen) = (with_code, Stage::Working, Seen::default());
        (self.typing, self.opened, self.sent, self.slow) = (false, false, false, false);
        (self.copied, self.focused) = (None, false);
        cx.notify();
        let Some(tool) = accounts::tool(self.backend) else { return };
        let mut args = vec!["login", tool];
        args.extend(agent(self.backend).device_flag.filter(|_| with_code));
        let started = launch::beside("stardust").and_then(|stardust| {
            Process::start(self.backend, &stardust, &args)
                .map_err(|e| live!(sign_in.cannot_start, error = e))
        });
        let output = match started {
            Ok((process, output)) => {
                self.process = Some(process);
                output
            }
            Err(e) => return self.stage = Stage::Failed(e),
        };
        self.follow = cx.spawn(async move |this, cx| {
            while let Ok(output) = output.recv().await {
                match output {
                    Output::Seen(seen) => {
                        let _ = this.update(cx, |this, cx| this.see(seen, cx));
                    }
                    Output::Ended { ok } => {
                        let Ok(Some(model)) = this.update(cx, |this, cx| this.ended(ok, cx)) else {
                            return;
                        };
                        let Ok(backend) = this.read_with(cx, |this, _| this.backend) else {
                            return;
                        };
                        let limit = (25, Duration::from_millis(600));
                        let saved = accounts::settled(&model, backend, true, limit, cx).await;
                        let _ = this.update(cx, |this, cx| this.finish(saved, cx));
                    }
                }
            }
        });
        self.patience = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            });
            cx.background_executor().timer(LIMIT - SLOW).await;
            let _ = this.update(cx, |this, cx| {
                if matches!(this.stage, Stage::Working) {
                    this.stop(cx);
                    this.stage = Stage::Failed(live!(sign_in.timed_out));
                    cx.notify();
                }
            });
        });
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.process = None;
        self.follow = Task::ready(());
        self.code.update(cx, |code, cx| code.set_text("", cx));
    }

    fn see(&mut self, seen: Seen, cx: &mut Context<Self>) {
        self.sent &= !seen.asks;
        self.typing |= seen.refused;
        self.seen = seen;
        cx.notify();
    }

    fn ended(&mut self, ok: bool, cx: &mut Context<Self>) -> Option<Entity<Model>> {
        self.process = None;
        cx.notify();
        if ok {
            self.stage = Stage::Saving;
            return Some(self.model.clone());
        }
        self.stage = Stage::Failed(match self.seen.trouble.clone().or(self.seen.said.clone()) {
            Some(said) => live!(sign_in.failed_because, reason = said),
            None if self.sent => live!(sign_in.code_failed),
            None => live!(sign_in.failed),
        });
        None
    }

    fn finish(&mut self, saved: bool, cx: &mut Context<Self>) {
        self.stage = if saved {
            cx.emit(Outcome::Ready);
            Stage::Ready
        } else {
            Stage::Failed(live!(sign_in.not_saved))
        };
        cx.notify();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(link) = &self.seen.link {
            cx.open_url(link);
            (self.opened, self.focused) = (true, false);
            cx.notify();
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let Some(process) = self.process.as_mut().filter(|_| !self.sent) else { return };
        if process.answer(self.code.read(cx).text()) {
            self.sent = true;
            (self.seen.refused, self.seen.trouble) = (false, None);
            self.code.update(cx, |code, cx| code.set_text("", cx));
        } else {
            (self.seen.refused, self.seen.trouble) = (true, None);
        }
        cx.notify();
    }

    fn terminal(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        accounts::login_in_terminal(&self.model, self.backend, cx);
        cx.emit(Outcome::Closed);
    }

    fn pastes(&self) -> bool {
        let alone = self.seen.link.as_deref().is_some_and(returns_alone);
        self.typing || ((self.seen.asks || self.sent) && !alone)
    }

    fn copy(&self, id: &'static str, text: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let done = self.copied == Some(id);
        let label = if id == "copy-link" { t!(sign_in.copy_link) } else { t!(sign_in.copy_code) };
        let text = text.to_owned();
        icon_button(id, if done { "check" } else { "copy" }, label, Look::Soft, true).on_click(
            cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.copied = Some(id);
                cx.notify();
            }),
        )
    }

    fn page(&self, link: &str, cx: &mut Context<Self>) -> Div {
        let first = !self.opened;
        let look = if first { Look::Solid(COLOR_ACCENT_CERENKOV) } else { Look::Soft };
        let color = if first { COLOR_TEXT_ON_ACCENT } else { COLOR_TEXT_PRIMARY };
        let label = if first { t!(sign_in.open) } else { t!(sign_in.open_again) };
        div()
            .flex()
            .gap_2()
            .child(
                button("open-browser", "", look, true)
                    .aria_label(label)
                    .flex_1()
                    .child(glyph("globe", 15., color))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| this.open(cx))),
            )
            .child(self.copy("copy-link", link, cx))
    }

    fn device_code(&self, code: &str, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .py_2()
                    .flex()
                    .justify_center()
                    .rounded(px(RADIUS_PANEL_CONTROL))
                    .bg(veil(0.07))
                    .text_size(px(20.))
                    .line_height(px(28.))
                    .font_family(mono())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(code.to_owned()),
            )
            .child(self.copy("copy-code", code, cx))
    }

    fn paste(&self, cx: &mut Context<Self>) -> Div {
        let ready = !self.sent && !self.code.read(cx).text().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.code.clone()))
                    .child(
                        button(
                            "send-code",
                            t!(sign_in.send),
                            Look::Solid(COLOR_ACCENT_CERENKOV),
                            ready,
                        )
                        .h_auto()
                        .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
            .when(self.seen.refused, |d| {
                d.child(div().text_size(SMALL).text_color(COLOR_SEMANTIC_FAULT).child(
                    match &self.seen.trouble {
                        Some(reason) => reason.clone(),
                        None => t!(sign_in.refused).to_owned(),
                    },
                ))
            })
    }

    fn working(&self, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().gap_5();
        let Some(link) = &self.seen.link else {
            let odd = self.seen.untrusted.as_ref().map(|link| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(warning(t!(sign_in.untrusted)))
                    .child(boxed().text_size(SMALL).font_family(mono()).child(link.clone()))
            });
            let slow = self.slow && odd.is_none();
            return body
                .children(odd)
                .when(self.seen.untrusted.is_none(), |d| d.child(wait(t!(sign_in.preparing))))
                .when(slow, |d| d.child(muted().text_size(SMALL).child(t!(sign_in.slow))));
        };
        let last = match &self.seen.code {
            Some(code) => step(2, t!(sign_in.write_code)).child(self.device_code(code, cx)),
            None if self.pastes() => step(2, t!(sign_in.paste_code)).child(self.paste(cx)),
            None => step(2, t!(sign_in.come_back)),
        };
        body.child(step(1, t!(sign_in.enter, host = host(link))).child(self.page(link, cx)))
            .child(last)
            .when(self.opened || self.sent, |d| {
                d.child(wait(if self.sent { t!(sign_in.checking) } else { t!(sign_in.waiting) }))
            })
    }

    fn ways(&self, cx: &mut Context<Self>) -> Div {
        let way = |id: &'static str, label: &'static str| {
            button(id, label, Look::Ghost, true).px_2().text_size(SMALL)
        };
        let working = matches!(self.stage, Stage::Working);
        let link = self.seen.link.is_some();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .ml(px(-8.))
            .child(
                way("terminal", t!(sign_in.terminal))
                    .on_click(cx.listener(|this, _, _, cx| this.terminal(cx))),
            )
            .when(agent(self.backend).device_flag.is_some(), |d| {
                let (next, label) = match self.with_code {
                    true => (false, t!(sign_in.without_code)),
                    false => (true, t!(sign_in.with_code)),
                };
                d.child(way("way", label).on_click(cx.listener(move |this, _, _, cx| {
                    this.start(next, cx);
                })))
            })
            .when(working && link && self.seen.asks && !self.pastes(), |d| {
                d.child(way("have-code", t!(sign_in.have_code)).on_click(cx.listener(
                    |this, _, _, cx| {
                        (this.typing, this.focused) = (true, false);
                        cx.notify();
                    },
                )))
            })
    }

    fn actions(&self, cx: &mut Context<Self>) -> Div {
        let row = div().flex().items_center().gap_2();
        let ways = self.ways(cx);
        let close = |label: &'static str, look| {
            button("cancel", label, look, true)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Outcome::Closed)))
        };
        match self.stage {
            Stage::Working => row.child(ways).child(close(t!(common.cancel), Look::Soft)),
            Stage::Saving => row,
            Stage::Ready => row
                .justify_end()
                .child(close(t!(sign_in.finish), Look::Solid(COLOR_ACCENT_CERENKOV))),
            Stage::Failed(_) => row.child(ways).child(close(t!(common.cancel), Look::Soft)).child(
                button("retry", t!(sign_in.retry), Look::Solid(COLOR_ACCENT_CERENKOV), true)
                    .on_click(cx.listener(|this, _, _, cx| this.start(this.with_code, cx))),
            ),
        }
    }
}

fn step(number: u32, text: impl Into<SharedString>) -> Div {
    div().flex().flex_col().gap_2p5().child(
        div()
            .flex()
            .items_center()
            .gap_2p5()
            .child(
                div()
                    .flex_none()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(fade(COLOR_ACCENT_CERENKOV, 0.16))
                    .text_size(SMALL)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(COLOR_ACCENT_CERENKOV)
                    .child(number.to_string()),
            )
            .child(div().flex_1().min_w_0().child(text.into())),
    )
}

fn wait(text: &'static str) -> Div {
    let turn = Animation::new(Duration::from_millis(1100)).repeat();
    let wheel = svg()
        .path("wait")
        .flex_none()
        .size(px(15.))
        .text_color(COLOR_ACCENT_CERENKOV)
        .with_animation("wait", turn, |icon, delta| {
            icon.with_transformation(Transformation::rotate(percentage(delta)))
        });
    muted().flex().items_center().gap_2p5().child(wheel).child(text)
}

impl Render for SignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pastes = matches!(self.stage, Stage::Working) && self.pastes();
        if pastes && !std::mem::replace(&mut self.focused, true) {
            window.focus(&self.code.focus_handle(cx), cx);
        }
        let tool = self.backend.label();
        let body: AnyElement = match &self.stage {
            Stage::Working => self.working(cx).into_any_element(),
            Stage::Saving => wait(t!(sign_in.saving)).into_any_element(),
            Stage::Ready => div()
                .flex()
                .items_center()
                .gap_3()
                .child(sign("check", COLOR_SEMANTIC_VERIFIED))
                .child(div().flex_1().min_w_0().child(t!(sign_in.ready, tool = tool)))
                .into_any_element(),
            Stage::Failed(error) => fault(&error.to_string()).into_any_element(),
        };
        let title = match self.stage {
            Stage::Ready => t!(sign_in.done).to_owned(),
            _ => t!(sign_in.title, tool = tool),
        };
        let note = matches!(self.stage, Stage::Working).then(|| {
            muted().text_size(SMALL).line_height(px(17.)).child(t!(sign_in.note, tool = tool))
        });
        floating()
            .key_context("Menu")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.send(cx)))
            .w(px(WIDTH))
            .max_w_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(logo(self.backend, 26.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        dismiss("close-sign-in")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Outcome::Closed))),
                    ),
            )
            .child(body)
            .children(note)
            .child(self.actions(cx))
    }
}
