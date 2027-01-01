use gpui::{
    Action, Anchor, App, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, Global,
    MouseButton, Rgba, SharedString, Stateful, Window, anchored, deferred, div, prelude::*,
};
use stardust_core::{Backend, Failure, ModeSupport, PermissionMode, ProjectId, run::RunId};
use stardust_texts::{permission_mode as name, t};

use super::{
    Confirm, Dismiss, FocusNext, FocusPrevious, SelectDown, SelectUp, accounts, act,
    context_menu::step,
    explorer::{First, Last},
    widgets::*,
};
use crate::{
    model::{Changes, Model, no_sandbox},
    settings::Settings,
    text::{explain, live, sentence},
    theme::*,
};

const MENU_W: f32 = 348.;
const QUESTION_W: f32 = 440.;
const HELP: &str = "https://github.com/termi7805/stardust/blob/main/docs/permission-modes.md#if-the-sandbox-does-not-start";

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct ChooseMode;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct SwitchMode(pub Option<PermissionMode>);

pub fn icon(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Sandbox => "lock",
        PermissionMode::Ask => "question",
        PermissionMode::Automatic => "verifier",
        PermissionMode::FullAccess => "unlock",
    }
}

pub fn color(mode: PermissionMode) -> Rgba {
    match mode {
        PermissionMode::Sandbox => COLOR_SEMANTIC_VERIFIED,
        PermissionMode::Ask | PermissionMode::Automatic => COLOR_ACCENT_CERENKOV,
        PermissionMode::FullAccess => COLOR_SEMANTIC_FAULT,
    }
}

fn quiet(mode: PermissionMode) -> Rgba {
    if mode.uses_sandbox() { COLOR_TEXT_MUTED } else { color(mode) }
}

pub fn note(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Sandbox => t!(modes.sandbox_note),
        PermissionMode::Ask => t!(modes.ask_note),
        PermissionMode::Automatic => t!(modes.automatic_note),
        PermissionMode::FullAccess => t!(modes.full_access_note),
    }
}

pub fn refused(why: &Failure) -> String {
    match no_sandbox(why) {
        true => format!("{}\n{}", t!(modes.no_sandbox), t!(modes.no_sandbox_note)),
        false => sentence(why),
    }
}

pub fn mark(mode: PermissionMode) -> Div {
    let color = quiet(mode);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .text_size(SMALL)
        .text_color(color)
        .child(glyph(icon(mode), 13., color))
        .child(name(mode))
}

pub fn sign(id: impl Into<gpui::ElementId>, mode: PermissionMode) -> Option<Stateful<Div>> {
    let told = SharedString::from(t!(modes.chip, mode = name(mode)));
    (!mode.uses_sandbox()).then(|| {
        div()
            .id(id)
            .flex_none()
            .aria_label(told.clone())
            .child(glyph(icon(mode), 13., color(mode)))
            .tooltip(move |_, cx| tip_view(told.clone(), cx))
    })
}

pub fn inherited(mode: PermissionMode, from_project: bool) -> String {
    match from_project {
        true => t!(modes.from_project, mode = name(mode)),
        false => t!(modes.from_default, mode = name(mode)),
    }
}

fn origin(own: bool, from_project: bool) -> &'static str {
    match (own, from_project) {
        (true, _) => t!(modes.own_origin),
        (false, true) => t!(modes.project_origin),
        (false, false) => t!(modes.default_origin),
    }
}

pub fn other(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    button(id, t!(modes.other), Look::Ghost, true)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ChooseMode), cx))
}

pub fn jailed(failure: &Failure) -> Div {
    let (title, help) = match accounts::sign_in(failure) {
        Some(sign_in) => (t!(modes.locked), sign_in),
        None => {
            let help = button("fix-sandbox", t!(modes.how_to_fix), Look::Soft, true);
            (t!(modes.jailed), help.on_click(|_, _, cx| cx.open_url(HELP)))
        }
    };
    let text = format!("{title}\n{} {}", sentence(failure), t!(modes.jailed_note));
    let other = other("other-mode");
    let buttons = div().pl(px(44.)).flex().flex_wrap().gap_2().child(help).child(other);
    fault(&text).flex_wrap().child(div().w_full().child(buttons))
}

pub enum ModeEvent {
    Opened,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

pub struct ModePicker {
    model: Entity<Model>,
    run: Option<RunId>,
    backend: Backend,
    project: Option<ProjectId>,
    own: Option<PermissionMode>,
    side: Side,
    compact: bool,
    open: bool,
    marked: Option<usize>,
    focus: FocusHandle,
}

impl EventEmitter<ModeEvent> for ModePicker {}

impl ModePicker {
    pub fn new(model: Entity<Model>, side: Side, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&model, |this, _, changes, cx| {
            let mask = Changes::SESSIONS | Changes::JOBS | Changes::PROJECTS | Changes::STATUS;
            if changes.intersects(mask) {
                if this.open && this.why_not(cx).is_some() {
                    this.close(cx);
                }
                cx.notify();
            }
        })
        .detach();
        Self {
            model,
            run: None,
            backend: Backend::Claude,
            project: None,
            own: None,
            side,
            compact: false,
            open: false,
            marked: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn follow(&mut self, run: RunId, cx: &mut Context<Self>) {
        if self.run.replace(run) != Some(run) {
            self.open = false;
            cx.notify();
        }
    }

    pub fn start(&mut self, backend: Backend, project: Option<ProjectId>) {
        (self.backend, self.project) = (backend, project);
    }

    pub fn own(&self) -> Option<PermissionMode> {
        self.own
    }

    pub fn set(&mut self, own: Option<PermissionMode>, cx: &mut Context<Self>) {
        self.own = own;
        cx.notify();
    }

    pub fn fit(&mut self, compact: bool) {
        self.compact = compact;
    }

    fn inherited(&self, cx: &App) -> (PermissionMode, bool) {
        let model = self.model.read(cx);
        match self.run {
            Some(run) => model.inherited(model.project_of_run(run)),
            None => model.starting(self.project, self.backend),
        }
    }

    fn chosen(&self, cx: &App) -> Option<PermissionMode> {
        match self.run {
            Some(run) => self.model.read(cx).held(run).filter(|held| held.own).map(|h| h.mode),
            None => self.own,
        }
    }

    pub fn now(&self, cx: &App) -> PermissionMode {
        let held = self.run.and_then(|run| self.model.read(cx).held(run));
        held.map_or_else(|| self.own.unwrap_or(self.inherited(cx).0), |held| held.mode)
    }

    pub fn refusal(&self, mode: PermissionMode, cx: &App) -> Option<Failure> {
        let model = self.model.read(cx);
        match self.run {
            Some(run) => model.run_refuses(run, mode),
            None => model.refusal(self.backend, mode),
        }
    }

    fn why_not(&self, cx: &App) -> Option<&'static str> {
        let model = self.model.read(cx);
        let run = self.run?;
        match model.is_busy(run) {
            true => Some(t!(modes.busy)),
            false => (!model.online()).then(|| t!(modes.offline)),
        }
    }

    pub fn offers(&self, cx: &App) -> Vec<(&'static str, String, Option<PermissionMode>)> {
        if self.why_not(cx).is_some() {
            return vec![];
        }
        let (now, (mode, from_project)) = (self.chosen(cx), self.inherited(cx));
        let ready = |mode: &PermissionMode| self.refusal(*mode, cx).is_none();
        let own = PermissionMode::ALL.into_iter().filter(|mode| now != Some(*mode)).filter(ready);
        let own = own.map(|m| (icon(m), t!(modes.chip, mode = name(m)), Some(m)));
        let back = now
            .filter(|_| ready(&mode))
            .map(|_| (icon(mode), t!(modes.chip, mode = inherited(mode, from_project)), None));
        own.chain(back).collect()
    }

    fn ready(&self, cx: &App) -> Vec<bool> {
        let all = PermissionMode::ALL.into_iter().chain([self.inherited(cx).0]);
        all.map(|mode| self.refusal(mode, cx).is_none()).collect()
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.why_not(cx).is_some() {
            return;
        }
        act(&self.model, cx, Model::read_backends);
        let chosen = self.chosen(cx);
        let at = PermissionMode::ALL.iter().position(|mode| chosen == Some(*mode));
        (self.open, self.marked) = (true, Some(at.unwrap_or(PermissionMode::ALL.len())));
        window.focus(&self.focus, cx);
        cx.emit(ModeEvent::Opened);
        cx.notify();
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.hide(cx);
        cx.emit(ModeEvent::Closed);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        self.marked = step(&self.ready(cx), self.marked, by);
        cx.notify();
    }

    fn pick(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.ready(cx).get(ix).copied().unwrap_or_default() {
            self.close(cx);
            let mode = PermissionMode::ALL.get(ix).copied();
            let this = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.switch(mode, window, cx));
            });
        }
    }

    pub fn switch(
        &mut self,
        mode: Option<PermissionMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.now(cx);
        let wanted = mode.unwrap_or(self.inherited(cx).0);
        if self.why_not(cx).is_some() || mode == self.chosen(cx) {
            return;
        }
        if let Some(failure) = self.refusal(wanted, cx) {
            return act(&self.model, cx, |m| m.fail(failure.into()));
        }
        let this = cx.weak_entity();
        let run = self.run;
        let change = move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                match run {
                    Some(run) => act(&this.model, cx, |m| m.set_mode(run, mode)),
                    None => this.own = mode,
                }
                cx.notify();
            });
        };
        let model = self.model.clone();
        warner(&model, cx).update(cx, |warner, cx| {
            warner.ask(Question::new(wanted, now, None), change, window, cx);
        });
    }

    fn row(
        &self,
        ix: usize,
        (sign, tint): (&'static str, Rgba),
        title: String,
        detail: Option<String>,
        (ready, chosen): (bool, bool),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let told = [Some(title.clone()), detail.clone()];
        let told = told.into_iter().flatten().collect::<Vec<_>>().join(". ");
        let marked = ready && self.marked == Some(ix);
        div()
            .id(("mode", ix))
            .flex_none()
            .px_2p5()
            .py_1p5()
            .flex()
            .items_start()
            .gap_2p5()
            .rounded(px(RADIUS_BADGE))
            .aria_label(told)
            .when(marked, |d| d.bg(veil(0.13)))
            .when(ready, |d| d.cursor_pointer())
            .child(div().flex_none().h(LINE).flex().items_center().child(glyph(
                sign,
                16.,
                if ready { tint } else { COLOR_SYNTAX_COMMENT },
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .when(!ready, |d| d.text_color(COLOR_TEXT_MUTED))
                            .child(title),
                    )
                    .children(detail.map(|text| muted().text_size(SMALL).child(text))),
            )
            .when(chosen, |d| {
                let check = glyph("check", 16., COLOR_ACCENT_CERENKOV);
                d.child(div().flex_none().h(LINE).flex().items_center().child(check))
            })
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.marked != Some(ix) {
                    this.marked = Some(ix);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(ix, window, cx)))
    }

    fn menu(&self, cx: &mut Context<Self>) -> Div {
        let (chosen, (mode, from_project)) = (self.chosen(cx), self.inherited(cx));
        let rows = PermissionMode::ALL.into_iter().enumerate().map(|(ix, mode)| {
            let refused = self.refusal(mode, cx);
            let state = (refused.is_none(), chosen == Some(mode));
            let sign_in = refused.as_ref().and_then(accounts::sign_in).map(|sign_in| {
                let close = cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| this.close(cx));
                div()
                    .flex()
                    .pl(px(36.))
                    .pb_1p5()
                    .child(sign_in.on_mouse_up(MouseButton::Left, close))
            });
            let detail = refused.map_or_else(|| note(mode).to_owned(), |why| self::refused(&why));
            let row =
                self.row(ix, (icon(mode), color(mode)), name(mode).into(), Some(detail), state, cx);
            div().flex_none().child(row).children(sign_in)
        });
        let rows = rows.collect::<Vec<_>>();
        let refused = self.refusal(mode, cx);
        let state = (refused.is_none(), chosen.is_none());
        let back = self.row(
            PermissionMode::ALL.len(),
            ("back", COLOR_TEXT_MUTED),
            inherited(mode, from_project),
            refused.map(|why| sentence(&why)),
            state,
            cx,
        );
        menu(MENU_W)
            .key_context("ContextMenu")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.step(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.step(isize::MAX, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if let Some(ix) = this.marked {
                    this.pick(ix, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.close(cx)))
            .p_1p5()
            .flex()
            .flex_col()
            .gap_0p5()
            .children(rows)
            .child(div().flex_none().my_1().h(px(1.)).bg(COLOR_BORDER_SUBTLE))
            .child(back)
    }

    pub fn width(&self, window: &Window, cx: &App) -> f32 {
        match self.compact {
            true => 54.,
            false => text_width(name(self.now(cx)), window) + 64.,
        }
    }
}

pub fn closing(picker: &Entity<ModePicker>, view: Div, cx: &App) -> Div {
    let picker = picker.clone();
    view.when(picker.read(cx).open, |d| {
        d.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            picker.update(cx, |picker, cx| picker.close(cx));
        })
    })
}

impl Render for ModePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (now, why_not) = (self.now(cx), self.why_not(cx));
        let label = t!(modes.chip, mode = name(now));
        let from = origin(self.chosen(cx).is_some(), self.inherited(cx).1);
        let told = [Some(label.as_str()), Some(from), why_not];
        let told = SharedString::from(told.into_iter().flatten().collect::<Vec<_>>().join(" · "));
        let (tint, tip) = (quiet(now), told.clone());
        let ready = why_not.is_none();
        let chip = button("pick-mode", "", Look::Ghost, ready)
            .aria_label(told)
            .max_w_full()
            .px_2()
            .text_color(tint)
            .when(self.open, |b| b.bg(veil(0.09)))
            .child(glyph(icon(now), 15., tint))
            .when(!self.compact, |b| {
                b.child(div().min_w_0().truncate().text_color(tint).child(name(now)))
            })
            .child(glyph("chevron", 14., tint))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!self.open, |b| b.tooltip(move |_, cx| tip_view(tip.clone(), cx)))
            .on_click(cx.listener(|this, _, window, cx| match this.open {
                true => this.close(cx),
                false => this.show(window, cx),
            }));
        let list = self.open.then(|| {
            let (place, anchor) = match self.side {
                Side::Above => (div().absolute().top(px(-8.)).right_0(), Anchor::BottomRight),
                Side::Below => (div().absolute().top(px(38.)).right_0(), Anchor::TopRight),
            };
            let list = anchored().anchor(anchor).snap_to_window_with_margin(px(12.));
            place.child(deferred(list.child(self.menu(cx))))
        });
        div().relative().flex_none().child(chip).children(list)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Everywhere,
    Project,
}

pub struct Question {
    mode: PermissionMode,
    now: PermissionMode,
    scope: Option<Scope>,
}

impl Question {
    pub fn new(mode: PermissionMode, now: PermissionMode, scope: Option<Scope>) -> Self {
        Self { mode, now, scope }
    }

    fn needed(&self, sandbox: bool, warned: &[PermissionMode]) -> bool {
        !self.mode.uses_sandbox()
            && (sandbox || self.mode != PermissionMode::Ask)
            && self.mode != self.now
            && (self.scope.is_some() || !warned.contains(&self.mode))
    }
}

type Change = Box<dyn FnOnce(&mut Window, &mut App)>;

struct Asked {
    question: Question,
    change: Change,
    stay: FocusHandle,
    go: FocusHandle,
    back: Option<FocusHandle>,
}

pub struct Warner {
    model: Entity<Model>,
    asked: Option<Asked>,
}

struct Shared(Entity<Warner>);

impl Global for Shared {}

pub fn warner(model: &Entity<Model>, cx: &mut App) -> Entity<Warner> {
    if let Some(Shared(warner)) = cx.try_global() {
        return warner.clone();
    }
    let new = cx.new(|_| Warner { model: model.clone(), asked: None });
    cx.set_global(Shared(new.clone()));
    new
}

fn warned() -> Vec<PermissionMode> {
    if cfg!(test) { vec![] } else { Settings::load().warned_modes }
}

impl Warner {
    pub fn ask(
        &mut self,
        question: Question,
        change: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !question.needed(self.model.read(cx).has_sandbox(), &warned()) {
            return window.defer(cx, change);
        }
        let handle = || cx.focus_handle().tab_stop(true);
        let (stay, go, back) = (handle(), handle(), window.focused(cx));
        window.focus(&stay, cx);
        self.asked = Some(Asked { question, change: Box::new(change), stay, go, back });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Asked> {
        let mut asked = self.asked.take()?;
        if let Some(back) = asked.back.take() {
            window.focus(&back, cx);
        }
        cx.notify();
        Some(asked)
    }

    pub fn withdraw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close(window, cx).is_some()
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Asked { question, change, .. }) = self.close(window, cx) else { return };
        let mut settings = Settings::load();
        if !settings.warned_modes.contains(&question.mode) {
            settings.warned_modes.push(question.mode);
            if let Err(e) = settings.save() {
                act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
            }
        }
        window.defer(cx, change);
    }

    pub fn asked(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Asked { question: Question { mode, now, scope }, stay, go, .. } =
            self.asked.as_ref()?;
        let (ask, text, confirm) = match mode {
            PermissionMode::Sandbox => return None,
            PermissionMode::Ask => {
                (t!(modes.ask_question), t!(modes.ask_warning), t!(modes.ask_confirm))
            }
            PermissionMode::Automatic => (
                t!(modes.automatic_question),
                match self.model.read(cx).has_sandbox() {
                    true => t!(modes.automatic_warning),
                    false => t!(modes.automatic_warning_open),
                },
                t!(modes.automatic_confirm),
            ),
            PermissionMode::FullAccess => (
                t!(modes.full_access_question),
                t!(modes.full_access_warning),
                t!(modes.full_access_confirm),
            ),
        };
        let keep = if now.uses_sandbox() { t!(modes.stay) } else { t!(common.cancel) };
        let wide = scope.map(|scope| match scope {
            Scope::Everywhere => t!(modes.everywhere),
            Scope::Project => t!(modes.in_project),
        });
        type Reply = fn(&mut Warner, &mut Window, &mut Context<Warner>);
        let choice = |id, label, look, focus: &FocusHandle, run: Reply| {
            button(id, label, look, true)
                .track_focus(focus)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
                .on_action(cx.listener(move |this, _: &Confirm, window, cx| run(this, window, cx)))
        };
        let back: Reply = |this, window, cx| drop(this.close(window, cx));
        let plate = plate(color(*mode)).child(glyph(icon(*mode), 17., color(*mode)));
        Some(
            floating()
                .key_context("Question")
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
                .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
                .w(px(QUESTION_W))
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(plate)
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(ask)),
                )
                .child(muted().child(text))
                .children(wide)
                .child(
                    div()
                        .pt_1()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(choice("stay", keep, Look::Soft, stay, back))
                        .child(choice("go", confirm, Look::Solid(color(*mode)), go, Self::accept)),
                ),
        )
    }

    fn turn(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Asked { stay, go, .. }) = &self.asked {
            window.focus(if stay.is_focused(window) { go } else { stay }, cx);
        }
    }

    #[cfg(test)]
    pub fn stays(&self, window: &Window) -> Option<bool> {
        self.asked.as_ref().map(|asked| asked.stay.is_focused(window))
    }
}

pub fn offered(model: &Model, backend: Backend) -> String {
    let support = model.support(backend);
    let ready = support.iter().filter(|support| support.available).map(|s| name(s.mode));
    let ready = ready.collect::<Vec<_>>();
    match &ready[..] {
        _ if support.is_empty() => t!(modes.reading).into(),
        [] => t!(modes.no_modes).into(),
        all if all.len() == PermissionMode::ALL.len() => t!(modes.all_four).into(),
        [only] => (*only).into(),
        [first @ .., last] => t!(modes.and, first = first.join(", "), last = last),
    }
}

pub fn missing(model: &Model, backend: Backend) -> Option<String> {
    let told = |s: &&ModeSupport| !s.available && !s.reason.as_ref().is_some_and(no_sandbox);
    let without: Vec<_> = model.support(backend).iter().filter(told).collect();
    let [first, rest @ ..] = &without[..] else { return None };
    if rest.is_empty() && first.mode == PermissionMode::Automatic {
        return Some(t!(modes.no_automatic).into());
    }
    first.reason.as_ref().map(explain)
}

pub fn tile(
    mode: PermissionMode,
    chosen: bool,
    ready: bool,
    why: Option<&Failure>,
) -> Stateful<Div> {
    let about = why.map_or_else(|| note(mode).to_owned(), refused);
    let border = if chosen { COLOR_ACCENT_CERENKOV } else { COLOR_BORDER_SUBTLE };
    let tint = if why.is_some() { COLOR_TEXT_MUTED } else { color(mode) };
    div()
        .id(("default-mode", mode as usize))
        .flex_1()
        .min_w(px(250.))
        .p_3()
        .flex()
        .items_start()
        .gap_2p5()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .border_color(border)
        .bg(COLOR_SURFACE_PANEL)
        .aria_label(format!("{}. {about}", name(mode)))
        .when(chosen, |d| d.bg(fade(COLOR_ACCENT_CERENKOV, 0.08)))
        .when(!ready && why.is_none(), |d| d.opacity(0.45))
        .when(ready, |d| {
            d.cursor_pointer()
                .tab_index(0)
                .hover(|s| s.border_color(COLOR_BORDER_STRONG))
                .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        })
        .child(div().h(LINE).flex().items_center().child(glyph(icon(mode), 16., tint)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .when(why.is_some(), |d| d.text_color(COLOR_TEXT_MUTED))
                        .child(name(mode)),
                )
                .child(muted().text_size(SMALL).child(about)),
        )
        .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionMode::*;

    #[test]
    fn leaving_the_sandbox_is_warned_once_for_each_mode_and_always_for_a_default() {
        let needed = |mode, now, scope, warned: &[PermissionMode]| {
            Question::new(mode, now, scope).needed(true, warned)
        };
        let open = |mode, now| Question::new(mode, now, None).needed(false, &[]);
        assert!(open(Automatic, Ask) && open(FullAccess, Ask));
        assert!(!open(Ask, FullAccess), "sin jaula, Preguntar es lo más prudente");
        assert!(needed(FullAccess, Sandbox, None, &[]));
        assert!(needed(FullAccess, Ask, None, &[Ask]), "cada modo avisa por su cuenta");
        assert!(!needed(FullAccess, Sandbox, None, &[FullAccess]));
        assert!(needed(FullAccess, Sandbox, Some(Scope::Everywhere), &[FullAccess]));
        assert!(!needed(Sandbox, FullAccess, None, &[]), "volver a la jaula no pregunta");
        assert!(!needed(Ask, Ask, None, &[]), "se hereda el mismo modo");
    }

    #[test]
    fn every_mode_has_its_own_drawing() {
        use gpui::AssetSource;
        for mode in PermissionMode::ALL {
            assert!(crate::assets::Assets.load(icon(mode)).unwrap().is_some());
        }
    }
}
