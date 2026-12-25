use std::collections::HashSet;

use gpui::{
    Anchor, AnyElement, App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, MouseButton, SharedString, Window, anchored, deferred, div, prelude::*,
    px,
};
use stardust_core::{Backend, Engine, Failure, SessionId, protocol::ModelInfo};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, OpenSignIn, accounts, act, effort::trail, input::TextInput, widgets::*,
};
use crate::{
    agent::agent,
    model::{Changes, Model, Offer, View},
    talk::Session,
    text::{effort_label, explain, live, model_label, split_model},
    theme::*,
};

const AGENTS_W: f32 = 176.;

pub enum EngineEvent {
    Opened,
    Chosen,
    Closed,
}

pub struct EnginePicker {
    model: Entity<Model>,
    of: Option<SessionId>,
    backend: Backend,
    model_name: String,
    effort: Option<String>,
    used: Option<String>,
    working: bool,
    typed: Entity<TextInput>,
    typing: bool,
    focus: FocusHandle,
    open: bool,
    shown: Backend,
    older: bool,
}

impl EventEmitter<EngineEvent> for EnginePicker {}

impl EnginePicker {
    pub fn new(model: Entity<Model>, engine: Engine, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&model, |this, model, changes, cx| {
            let view = model.read(cx).view;
            let mine = match this.of {
                Some(id) => view == View::Session(id),
                None => view == View::NewSession,
            };
            let entered = changes.intersects(Changes::VIEW) && mine;
            let connected = changes.intersects(Changes::STATUS)
                && if this.of.is_some() { mine } else { agent(this.backend).early_models };
            if entered || connected {
                this.read_unknown_models(cx);
            }
            if changes.intersects(Changes::SESSIONS) {
                this.split_old_name(cx);
            }
            if changes.intersects(Changes::STATUS | Changes::SESSIONS) {
                cx.notify();
            }
        })
        .detach();
        let typed = cx.new(|cx| TextInput::new(|| t!(start.model_name), 1, cx).bare());
        let Engine { backend, model: model_name, effort } = engine;
        Self {
            model,
            of: None,
            backend,
            model_name: model_name.unwrap_or_default(),
            effort,
            used: None,
            working: false,
            typed,
            typing: false,
            focus: cx.focus_handle(),
            open: false,
            shown: backend,
            older: false,
        }
    }

    pub fn engine(&self) -> Engine {
        let name = Some(self.model_name.as_str()).filter(|name| !name.is_empty());
        Engine::new(self.backend, name).with_effort(self.effort.as_deref())
    }

    pub fn set(&mut self, engine: Engine, cx: &mut Context<Self>) {
        (self.backend, self.effort) = (engine.backend, engine.effort);
        self.model_name = engine.model.unwrap_or_default();
        cx.notify();
    }

    pub fn follow(&mut self, session: &Session, cx: &mut Context<Self>) {
        let new = self.of.replace(session.id) != Some(session.id);
        (self.used, self.working) = (session.model.clone(), !session.status.waiting());
        self.set(session.engine.clone(), cx);
        self.shown = self.backend;
        self.split_old_name(cx);
        if new {
            self.open = false;
            self.read_unknown_models(cx);
        }
    }

    pub fn trouble(&self, cx: &App) -> Option<String> {
        self.problem(self.backend, cx)
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.open, self.shown, self.typing) = (true, self.backend, false);
        self.older = self.offered(self.backend, cx).iter().any(|m| m.older && self.chosen(m));
        act(&self.model, cx, Model::read_backends);
        self.read_models(cx);
        self.typed.update(cx, |input, cx| input.set_text("", cx));
        window.focus(&self.focus, cx);
        cx.emit(EngineEvent::Opened);
        cx.notify();
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.hide(cx);
        cx.emit(EngineEvent::Closed);
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.typed.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.close(cx);
        } else if Engine::new(self.shown, Some(&name)).valid() {
            self.choose_model(name, window, cx);
        }
    }

    fn read_unknown_models(&self, cx: &mut Context<Self>) {
        let backend = self.backend;
        let known = matches!(self.model.read(cx).models.get(&backend), Some(Offer::Ready(_)));
        if !known && self.problem(backend, cx).is_none() {
            act(&self.model, cx, |m| m.read_models(backend));
        }
    }

    fn choose_model(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem(self.shown, cx).is_none() {
            let known = self.offered(self.shown, cx).into_iter().find(|m| m.name == name);
            let kept = self.effort.take().filter(|_| self.backend == self.shown);
            self.effort = known.as_ref().and_then(|model| fitting(model, kept));
            (self.backend, self.model_name) = (self.shown, name);
            self.typing = false;
            cx.emit(EngineEvent::Chosen);
        }
        match self.levels(cx) {
            Some(_) => window.focus(&self.focus, cx),
            None => self.close(cx),
        }
        cx.notify();
    }

    fn split_old_name(&mut self, cx: &App) {
        if let Some(Offer::Ready(models)) = self.model.read(cx).models.get(&self.backend)
            && self.effort.is_none()
            && let Some((name, effort)) = split_effort(models, &self.model_name)
        {
            (self.model_name, self.effort) = (name, Some(effort));
        }
    }

    fn levels(&self, cx: &App) -> Option<(Vec<String>, Option<usize>, Option<String>)> {
        let all = self.offered(self.backend, cx);
        let model = all.into_iter().find(|m| m.name == self.model_name)?;
        let used = self.effort.as_ref().or(model.default_effort.as_ref());
        let at = used.and_then(|used| model.efforts.iter().position(|effort| effort == used));
        (!model.efforts.is_empty()).then_some((model.efforts, at, model.default_effort))
    }

    fn step_effort(&mut self, up: bool, cx: &mut Context<Self>) {
        if let Some((levels, at, _)) = self.levels(cx) {
            let next = match (at, up) {
                (Some(at), true) => (at + 1).min(levels.len() - 1),
                (Some(at), false) => at.saturating_sub(1),
                (None, _) => 0,
            };
            self.effort = levels.into_iter().nth(next);
            cx.emit(EngineEvent::Chosen);
            cx.notify();
        }
    }

    fn efforts(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (levels, at, default) = self.levels(cx).filter(|_| self.shown == self.backend)?;
        let chosen = at.map(|at| levels[at].clone());
        let usual = chosen.is_some() && chosen == default;
        let name = chosen.map_or_else(|| t!(effort.title).into(), |effort| effort_label(&effort));
        let count = levels.len();
        let stops: Vec<_> = levels
            .into_iter()
            .enumerate()
            .map(|(ix, effort)| {
                let pick = move |this: &mut Self, cx: &mut Context<Self>| {
                    if this.effort.as_ref() != Some(&effort) {
                        this.effort = Some(effort.clone());
                        cx.emit(EngineEvent::Chosen);
                        cx.notify();
                    }
                };
                let drag = pick.clone();
                div()
                    .id(("effort", ix))
                    .flex_1()
                    .h_full()
                    .cursor_pointer()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| pick(this, cx)),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(gpui::MouseButton::Left) {
                            drag(this, cx);
                        }
                    }))
            })
            .collect();
        let ends = |text: &'static str| muted().text_size(SMALL).child(text);
        let panel = div()
            .mt_1()
            .px_2p5()
            .pt_2p5()
            .pb_1p5()
            .border_t_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .when(usual, |d| d.child(ends(t!(effort.usual)))),
            )
            .child(trail(count, at, stops))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(ends(t!(effort.faster)))
                    .child(ends(t!(effort.smarter))),
            );
        Some(panel)
    }

    fn problem(&self, backend: Backend, cx: &App) -> Option<String> {
        let problem = explain(self.model.read(cx).problem(backend)?);
        let label = backend.label();
        Some(if problem.contains(label) { problem } else { format!("{label}: {problem}") })
    }

    fn offered(&self, backend: Backend, cx: &App) -> Vec<ModelInfo> {
        let default =
            |model: ModelInfo| ModelInfo { label: t!(start.default_model).into(), ..model };
        let mut all = vec![];
        if let Some(Offer::Ready(models)) = self.model.read(cx).models.get(&backend) {
            all.extend(models.iter().cloned());
        }
        match all.iter().position(|m| m.name.is_empty()) {
            Some(at) => {
                let model = all.remove(at);
                all.insert(0, default(model));
            }
            None => all.insert(0, default(ModelInfo::new("", "", false))),
        }
        let known = all.iter().any(|m| m.name == self.model_name);
        if backend == self.backend && !known {
            all.insert(1, ModelInfo::new(&self.model_name, &self.model_name, false));
        }
        all
    }

    fn chosen(&self, model: &ModelInfo) -> bool {
        self.backend == self.shown && self.model_name == model.name
    }

    pub fn read_models(&self, cx: &mut Context<Self>) {
        let backend = self.shown;
        if self.problem(backend, cx).is_none() {
            act(&self.model, cx, |m| m.read_models(backend));
        }
    }

    fn describe(&self, problem: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let parts = problem.split('`').enumerate().map(|(ix, part)| {
            if ix % 2 == 0 {
                let part = part.trim_start_matches(['.', ',', ' ']).trim_end();
                let mut chars = part.chars();
                let first = chars.next()?.to_uppercase();
                let text = format!("{first}{}", chars.as_str());
                return Some(div().text_color(COLOR_TEXT_PRIMARY).child(text).into_any_element());
            }
            let command = part.to_owned();
            let copy = icon_button("copy", "copy", t!(start.copy), Look::Ghost, true).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    act(&this.model, cx, |m| m.inform(live!(start.order_copied)));
                }),
            );
            let row = div()
                .id(("command", ix))
                .pl_2p5()
                .pr_1()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(RADIUS_BADGE))
                .bg(COLOR_SURFACE_VOID)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono())
                        .text_size(SMALL)
                        .child(part.to_owned()),
                )
                .child(copy);
            Some(row.into_any_element())
        });
        parts.flatten().collect()
    }

    fn menu(&self, cx: &mut Context<Self>) -> Div {
        let agents = self.of.is_none().then(|| {
            Backend::ALL.map(|backend| {
                let ready = self.problem(backend, cx).is_none();
                option(backend.label(), self.shown == backend, ready)
                    .child(match ready {
                        true => logo(backend, 16.),
                        false => faded_logo(backend, 16.).into_any_element(),
                    })
                    .child(div().flex_1().child(backend.label()))
                    .when(!ready, |d| d.child(glyph("alert", 15., COLOR_SYNTAX_COMMENT)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        (this.shown, this.older, this.typing) = (backend, false, false);
                        this.read_models(cx);
                        cx.notify();
                    }))
            })
        });
        let problem = self.model.read(cx).problem(self.shown);
        let signed_out = problem.is_some_and(Failure::needs_sign_in);
        let right = match self.problem(self.shown, cx) {
            Some(problem) => div()
                .p_2p5()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(sign("alert", COLOR_SEMANTIC_CHECKPOINT))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t!(start.not_ready, tool = self.shown.label())),
                        ),
                )
                .map(|d| match accounts::tool(self.shown) {
                    Some(_) if signed_out => d.child(t!(sign_in.needed)),
                    _ => d.children(self.describe(&problem, cx)),
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .children(accounts::tool(self.shown).filter(|_| signed_out).map(|_| {
                            let look = Look::Solid(COLOR_ACCENT_CERENKOV);
                            button("login", t!(account.login), look, true).on_click(cx.listener(
                                |this, _, window, cx| {
                                    window.dispatch_action(Box::new(OpenSignIn(this.shown)), cx);
                                    this.open = false;
                                    cx.notify();
                                },
                            ))
                        }))
                        .child(
                            button("recheck", t!(start.check_again), Look::Soft, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    act(&this.model, cx, Model::read_backends);
                                    this.read_models(cx);
                                }),
                            ),
                        ),
                ),
            None => {
                let models = self.offered(self.shown, cx);
                let has_older = models.iter().any(|m| m.older);
                let provider = |m: &ModelInfo| {
                    let (provider, _) = m.name.split_once('/')?;
                    Some(SharedString::from(provider.to_owned()))
                };
                let providers: HashSet<_> = models.iter().filter_map(provider).collect();
                let (current, older): (Vec<_>, Vec<_>) = models.into_iter().partition(|m| !m.older);
                let older = older.into_iter().filter(|_| self.older);
                let rows = current.into_iter().chain(older).map(|model| {
                    let chosen = self.chosen(&model);
                    let from = provider(&model).filter(|_| providers.len() > 1);
                    let ModelInfo { name, label, .. } = model;
                    option(SharedString::from(format!("model-{name}")), chosen, true)
                        .flex_none()
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .children(from.map(|p| muted().flex_none().text_size(SMALL).child(p)))
                        .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_model(name.clone(), window, cx)
                        }))
                });
                let rows = rows.collect::<Vec<_>>();
                let note = match self.model.read(cx).models.get(&self.shown) {
                    Some(Offer::Reading) => Some(t!(start.reading_models).to_owned()),
                    Some(Offer::Failed(e)) => Some(t!(start.models_failed, error = e)),
                    _ => None,
                };
                let note = note.map(|n| muted().px_2p5().py_1p5().text_size(SMALL).child(n));
                let (text, icon) = match self.older {
                    true => (t!(start.show_less), "chevron-up"),
                    false => (t!(start.show_more), "chevron"),
                };
                let small = |id, text| button(id, text, Look::Ghost, true).text_size(SMALL).px_2();
                let more = small("older", text).child(glyph(icon, 12., COLOR_TEXT_MUTED)).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.older = !this.older;
                        cx.notify();
                    }),
                );
                let other = small("other", t!(start.other_model)).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.typing = true;
                        window.focus(&this.typed.focus_handle(cx), cx);
                        cx.notify();
                    },
                ));
                let foot = div().h(px(38.)).flex_none().flex().items_center();
                let foot = match self.typing {
                    true => foot
                        .pl_2p5()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(self.typed.clone()))
                        .child(
                            icon_button("use", "check", t!(start.use_model), Look::Ghost, true)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.confirm(window, cx)),
                                ),
                        ),
                    false => {
                        foot.when(has_older, |d| d.child(more)).child(div().flex_1()).child(other)
                    }
                };
                let foot = foot.mt_1().pt_1().border_t_1().border_color(COLOR_BORDER_SUBTLE);
                let list = div().id("models").max_h(px(222.)).overflow_y_scroll();
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(list.flex().flex_col().gap_0p5().children(rows))
                    .children(note)
                    .child(foot)
                    .children(self.efforts(cx))
                    .children(self.of.filter(|_| self.working).map(|_| {
                        let note = muted().px_2p5().py_1p5().text_size(SMALL);
                        note.child(t!(session.next_message))
                    }))
            }
        };
        let side = |d: Div| d.p_1p5().flex().flex_col().gap_0p5();
        menu(if self.of.is_some() { 540. - AGENTS_W } else { 540. })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if this.typing || this.shown != this.backend {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "left" => this.step_effort(false, cx),
                    "right" => this.step_effort(true, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .flex()
            .children(agents.map(|agents| {
                side(div())
                    .w(px(AGENTS_W))
                    .flex_none()
                    .border_r_1()
                    .border_color(COLOR_BORDER_SUBTLE)
                    .children(agents)
            }))
            .child(side(div()).flex_1().min_w_0().child(right))
    }

    pub fn width(&self, window: &Window, cx: &App) -> f32 {
        text_width(&self.label(cx).0, window) + 70.
    }

    fn label(&self, cx: &App) -> (String, String) {
        let used = self.used.as_deref().filter(|_| self.model_name.is_empty());
        let (name, level) = match used {
            Some(used) => split_model(self.backend, used),
            None => (self.model_name.as_str(), None),
        };
        let known = self.offered(self.backend, cx);
        let known = known.iter().find(|m| m.name == name && m.label != name);
        let model = match (name, known) {
            ("", _) => None,
            (_, Some(model)) => Some(model.label.clone()),
            (name, None) if self.of.is_some() => Some(model_label(name)),
            (name, None) => Some(name.into()),
        };
        let usual = self.levels(cx).and_then(|(levels, at, _)| levels.get(at?).cloned());
        let effort = self.effort.clone().or(level.map(Into::into)).or(usual);
        let parts = [model, effort.map(|effort| effort_label(&effort))];
        let chosen = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let agent = self.backend.label();
        let full = if chosen.is_empty() { agent.into() } else { format!("{agent} · {chosen}") };
        let short = match self.of {
            None => full.clone(),
            Some(_) if chosen.is_empty() => t!(start.default_model).into(),
            Some(_) => chosen,
        };
        (short, full)
    }
}

fn fitting(model: &ModelInfo, kept: Option<String>) -> Option<String> {
    kept.filter(|effort| model.efforts.contains(effort)).or_else(|| model.default_effort.clone())
}

fn split_effort(models: &[ModelInfo], name: &str) -> Option<(String, String)> {
    if models.iter().any(|model| model.name == name) {
        return None;
    }
    let (base, effort) = name.rsplit_once('-')?;
    let model = models.iter().find(|model| model.name == base)?;
    model.efforts.iter().any(|e| e == effort).then(|| (base.into(), effort.into()))
}

pub fn closing(picker: &Entity<EnginePicker>, view: Div, cx: &App) -> Div {
    let picker = picker.clone();
    view.when(picker.read(cx).open, |d| {
        d.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            picker.update(cx, |picker, cx| picker.close(cx));
        })
    })
}

impl Render for EnginePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (short, full) = self.label(cx);
        let chip = chip("pick-agent", logo(self.backend, 15.), short, self.open)
            .aria_label(full)
            .on_click(cx.listener(|this, _, window, cx| match this.open {
                true => this.close(cx),
                false => this.show(window, cx),
            }));
        let list = self.open.then(|| {
            let list = self
                .menu(cx)
                .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
                .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.close(cx)));
            let (place, anchor) = match self.of {
                Some(_) => (div().absolute().top(px(-8.)).right_0(), Anchor::BottomRight),
                None => (div().absolute().top(px(38.)).left_0(), Anchor::TopLeft),
            };
            let list = anchored().anchor(anchor).snap_to_window_with_margin(px(12.)).child(list);
            place.child(deferred(list))
        });
        div().relative().min_w_0().child(chip).children(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neon() -> ModelInfo {
        ModelInfo {
            efforts: ["low", "high"].map(Into::into).into(),
            default_effort: Some("high".into()),
            ..ModelInfo::new("gemini-4-neon", "Gemini 4 Neon", false)
        }
    }

    #[test]
    fn an_effort_is_kept_only_if_the_model_has_it() {
        let fitting = |kept: Option<&str>| fitting(&neon(), kept.map(Into::into));
        assert_eq!(fitting(Some("low")).as_deref(), Some("low"));
        assert_eq!(fitting(Some("max")).as_deref(), Some("high"));
        assert_eq!(fitting(None).as_deref(), Some("high"));
    }

    #[test]
    fn names_saved_with_their_effort_are_split() {
        let split = |name| split_effort(&[neon()], name);
        assert_eq!(split("gemini-4-neon-low"), Some(("gemini-4-neon".into(), "low".into())));
        assert_eq!(split("gemini-4-neon"), None);
        assert_eq!(split("gemini-4-neon-max"), None);
        assert_eq!(split("otro-low"), None);
    }
}
