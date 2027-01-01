use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, Focusable, Window, actions, div,
    prelude::*,
};
use stardust_core::{Engine, Failure, Problem, SessionId, Worktree, WorktreeError};
use stardust_texts::t;

use super::{
    act,
    commands::{self, Asked, CommandMenu, Own},
    conversation::TEXT_W,
    engine::{EngineEvent, EnginePicker},
    input::{Changed, Move, TextInput},
    manager::start_again,
    modes::{self, ModeEvent, ModePicker, Side},
    tray::Tray,
    watch,
    widgets::*,
};
use crate::{
    attach::{Files, Message},
    comments::InBox,
    fixes::to_add,
    model::{Changes, Model, NodeKey, View},
    sheet::Motion,
    talk::{Session, SessionStatus},
    theme::*,
};

actions!(session, [Send]);

const ICON_IN: f32 = -7.;
const NARROW: f32 = 560.;

#[derive(Clone, PartialEq)]
enum To {
    Session(SessionId),
    Step(NodeKey),
}

pub struct Sent;

pub struct Composer {
    model: Entity<Model>,
    input: Entity<TextInput>,
    commands: Entity<CommandMenu>,
    engine: Entity<EnginePicker>,
    mode: Entity<ModePicker>,
    tray: Entity<Tray>,
    to: Option<To>,
    drafts: Vec<(To, Message)>,
    recalled: Option<(u64, String)>,
    width: f32,
}

impl EventEmitter<Sent> for Composer {}

impl Composer {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mask = Changes::SESSIONS | Changes::STATUS | Changes::VIEW | Changes::JOBS;
        watch(&model, mask, cx);
        let input =
            cx.new(|cx| TextInput::new(|| t!(session.placeholder), 10, cx).bare().with_files());
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&input, |this, input, _: &Changed, cx| {
            if matches!(this.to, Some(To::Step(_))) && !input.read(cx).text().is_empty() {
                act(&this.model, cx, Model::hold);
            }
        })
        .detach();
        let tray = cx.new(|cx| Tray::new(model.clone(), &input, cx));
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let commands = cx.new(|cx| CommandMenu::new(model.clone(), input.clone(), &Own::ALL, cx));
        cx.observe(&commands, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&commands, window, |this, _, asked: &Asked, window, cx| {
            this.run(asked.0, &asked.1, window, cx);
        })
        .detach();
        let engine = cx.new(|cx| EnginePicker::new(model.clone(), Engine::default(), cx));
        cx.observe(&engine, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&engine, window, |this, picker, event, window, cx| match event {
            EngineEvent::Opened => this.mode.update(cx, |mode, cx| mode.hide(cx)),
            EngineEvent::Chosen => {
                let engine = picker.read(cx).engine();
                let Some(To::Session(id)) = this.to else { return };
                act(&this.model, cx, |m| m.set_engine(id, engine));
            }
            EngineEvent::Closed => this.focus(window, cx),
        })
        .detach();
        let mode = cx.new(|cx| ModePicker::new(model.clone(), Side::Above, cx));
        cx.observe(&mode, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&mode, window, |this, _, event, window, cx| match event {
            ModeEvent::Opened => this.engine.update(cx, |picker, cx| picker.hide(cx)),
            ModeEvent::Closed => this.focus(window, cx),
        })
        .detach();
        let (to, drafts, width) = (None, vec![], TEXT_W);
        Self { model, input, commands, engine, mode, tray, to, drafts, recalled: None, width }
    }

    pub fn tray(&self) -> &Entity<Tray> {
        &self.tray
    }

    pub fn engine(&self) -> &Entity<EnginePicker> {
        &self.engine
    }

    pub fn mode(&self) -> &Entity<ModePicker> {
        &self.mode
    }

    pub fn attach(&self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let repo = self.model.read(cx).repo();
        self.tray.update(cx, |tray, cx| tray.add(paths, repo.as_deref(), cx));
    }

    pub fn write(&self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let text = to_add(input.text(), text);
            if !text.is_empty() {
                input.add_paragraph(&text, cx);
            }
        });
    }

    pub fn comments(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Some(To::Session(id)) = self.to else { return None };
        let model = self.model.read(cx);
        let all = Some(model.comments_of(id)).filter(|all| !all.is_empty())?;
        let text = self.input.read(cx).text();
        let waiting = all.iter().filter(|comment| comment.in_box(text) != InBox::In).count();
        let shown = model.open_one().is_some_and(|(_, open)| open.diff.is_some());
        let label = match waiting {
            0 => t!(comments.placed, n = all.len()),
            n => t!(comments.waiting, n = n),
        };
        let place = (waiting > 0).then(|| {
            let place = button("place-comments", t!(comments.place), Look::Soft, true);
            place.on_click(cx.listener(move |this, _, window, cx| {
                let written = this.input.read(cx).text().to_owned();
                let text = act(&this.model, cx, |m| m.place_comments(id, &written));
                this.input.update(cx, |input, cx| input.rewrite(&text, cx));
                this.focus(window, cx);
            }))
        });
        let remove = (!shown).then(|| {
            let label = t!(comments.remove_all);
            let remove = icon_button("remove-comments", "trash", label, Look::Ghost, true);
            remove.on_click(cx.listener(move |this, _, _, cx| {
                act(&this.model, cx, |m| m.remove_comments(id, |_| true));
            }))
        });
        let line = card().w_full().max_w(px(TEXT_W)).min_h(px(38.)).pl_4().pr_1().py_1();
        let line = line.flex().items_center().gap_2().text_size(TEXT).line_height(LINE);
        let line = line
            .child(glyph("edit", 14., COLOR_TEXT_MUTED))
            .child(muted().flex_1().min_w_0().truncate().child(label))
            .children(place)
            .children(remove);
        Some(div().flex_none().w_full().flex().justify_center().px_6().pt_2().child(line))
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn draft(&self, cx: &App) -> ((String, Vec<PathBuf>), gpui::FocusHandle) {
        let text = self.input.read(cx).text().to_owned();
        ((text, self.tray.read(cx).files().paths()), self.input.focus_handle(cx))
    }

    pub fn fit(&mut self, width: f32) {
        self.width = width;
    }

    pub fn follow(&self, cx: &mut Context<Self>) {
        if let Some((session, _)) = self.model.read(cx).open_one() {
            let session = session.clone();
            self.engine.update(cx, |picker, cx| picker.follow(&session, cx));
        }
    }

    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let to = match model.view {
            View::Session(id) => To::Session(id),
            View::Workflow => match model.selected.clone() {
                Some(key) => To::Step(key),
                None => return,
            },
            _ => return,
        };
        if self.to.as_ref() != Some(&to) {
            self.turn_to(to.clone(), cx);
        }
        let To::Session(id) = to else { return };
        self.mode.update(cx, |picker, cx| picker.follow(id.into(), cx));
        let (unsent, arrived) = self.model.update(cx, |m, _| {
            let mine = |all: &mut Vec<(SessionId, Message)>| {
                all.extract_if(.., |(s, _)| *s == id)
                    .map(|(_, message)| message)
                    .collect::<Vec<_>>()
            };
            (mine(&mut m.unsent), mine(&mut m.arrived))
        });
        if unsent.is_empty() && arrived.is_empty() {
            return;
        }
        let text = self.input.read(cx).text().to_owned();
        let mut now = Message { text, files: self.tray.read(cx).files().clone() };
        if arrived.contains(&now) {
            now = Message::default();
        }
        let (mut texts, mut files) = (vec![], Files::default());
        for message in unsent.into_iter().chain([now]) {
            texts.push(message.text);
            files.join(message.files);
        }
        texts.retain(|text| !text.is_empty());
        self.put(Message { text: texts.join("\n\n"), files }, cx);
    }

    fn turn_to(&mut self, to: To, cx: &mut Context<Self>) {
        self.recalled = None;
        if let Some(old) = self.to.replace(to.clone()) {
            let text = self.input.read(cx).text().to_owned();
            let files = self.tray.read(cx).files().clone();
            self.drafts.retain(|(of, _)| *of != old);
            if !text.is_empty() || !files.is_empty() {
                self.drafts.push((old, Message { text, files }));
            }
        }
        let talks = matches!(to, To::Session(_));
        self.input.update(cx, |input, _| match talks {
            true => input.turn_into(|| t!(session.placeholder), true),
            false => input.turn_into(|| t!(job_view.directive_hint), false),
        });
        let draft = self.drafts.iter().position(|(of, _)| *of == to);
        let draft = draft.map(|ix| self.drafts.remove(ix).1).unwrap_or_default();
        self.put(draft, cx);
    }

    fn recall(&mut self, step: &Move, _: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let recalled = self.recalled.as_ref();
        let recalled = recalled.filter(|(_, text)| input.text() == text && input.at_end());
        let from = recalled.map(|(at, _)| *at);
        let back = match step {
            Move(Motion::Up, false) if from.is_some() || input.text().is_empty() => true,
            Move(Motion::Down, false) if from.is_some() => false,
            _ => return,
        };
        let Some(To::Session(id)) = self.to else { return };
        let open = self.model.read(cx).open.as_ref().filter(|open| open.id == id);
        let Some(talk) = open.and_then(|open| open.conversation.as_ref()) else { return };
        let found = match from {
            Some(from) if !back => talk.later(from),
            from => talk.earlier(from),
        };
        let found = found.map(|(at, text)| (at, text.to_owned()));
        if found.is_none() && back {
            return if from.is_some() {
                cx.stop_propagation()
            };
        }
        let text = found.as_ref().map(|(_, text)| text.clone()).unwrap_or_default();
        self.recalled = found;
        self.input.update(cx, |input, cx| input.rewrite(&text, cx));
        cx.stop_propagation();
    }

    fn put(&self, Message { text, files }: Message, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        self.tray.update(cx, |tray, cx| tray.set(files, cx));
    }

    fn run(&mut self, own: Own, rest: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, _)) = self.model.read(cx).open_one() else { return };
        let session = session.clone();
        let mut left = rest.to_owned();
        match own {
            Own::Model | Own::Effort => {
                self.engine.update(cx, |picker, cx| picker.show(window, cx));
            }
            Own::Rename if rest.is_empty() => left = format!("{} {}", own.name(), session.title),
            Own::Rename => {
                if !act(&self.model, cx, |m| m.rename_session(session.id, rest.into())) {
                    return;
                }
                left.clear();
            }
            Own::Clear => {
                let worktree = self.model.read(cx).worktree(session.worktree);
                if let Some(Err(e)) = worktree.map(Worktree::can_enter) {
                    return act(&self.model, cx, |m| {
                        m.fail(Failure::from(Problem::from(e)).into())
                    });
                }
                start_again(&self.model, &session, window, cx);
            }
        }
        self.input.update(cx, |input, cx| match left.is_empty() {
            true => input.set_text(left, cx),
            false => input.rewrite(&left, cx),
        });
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let Some(To::Session(id)) = self.to else { return self.instruct(cx) };
        if let Some((own, rest)) = Own::typed(&text) {
            return self.run(own, rest, window, cx);
        }
        let model = self.model.read(cx);
        let Some(session) = model.session(id) else { return };
        let files = self.tray.read(cx).files().clone();
        if (text.is_empty() && files.is_empty()) || !can_write(model, session) {
            return;
        }
        if act(&self.model, cx, |m| m.say(id, Message { text, files })) {
            self.put(Message::default(), cx);
            cx.emit(Sent);
        }
    }

    pub fn instruct(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let Some(To::Step(key)) = self.to.clone().filter(|_| !text.is_empty()) else { return };
        if self.model.read(cx).online() {
            act(&self.model, cx, |m| m.directive(key, text));
            self.put(Message::default(), cx);
        }
    }

    fn action(&self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let session = match self.to {
            Some(To::Session(id)) => model.session(id),
            _ => None,
        };
        let working = session.filter(|session| session.status == SessionStatus::Working);
        if let Some(id) = working.map(|session| session.id) {
            let ready = model.online() && model.can(id).interrupt;
            let stop = icon_button("stop", "stop", t!(session.stop), Look::Soft, ready);
            let stop = stop.on_click(cx.listener(move |this, _, window, cx| {
                if ready {
                    act(&this.model, cx, |m| m.interrupt(id));
                }
                this.focus(window, cx);
            }));
            return div()
                .flex()
                .gap_2()
                .child(stop)
                .child(self.sender(true, cx))
                .into_any_element();
        }
        self.sender(session.is_some(), cx)
    }

    fn sender(&self, talks: bool, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let session = match self.to {
            Some(To::Session(id)) => model.session(id),
            _ => None,
        };
        let working = session.is_some_and(|s| s.status == SessionStatus::Working);
        let ready = session.map_or(model.online(), |session| can_write(model, session));
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        let label = match talks {
            true if working => t!(queue.add),
            true => t!(session.send),
            false => t!(job_view.save_directive),
        };
        icon_button("send", "send", label, look, ready)
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus(window, cx);
                this.send(window, cx);
            }))
            .into_any_element()
    }
}

impl Composer {
    fn locked(&self, session: &Session, cx: &App) -> Option<Failure> {
        let model = self.model.read(cx);
        let run = session.id.into();
        let mode = model.held(run).filter(|_| !model.is_busy(run))?.mode;
        model.run_refuses(run, mode).filter(|why| why.sandbox_needs_account().is_some())
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let action = self.action(cx);
        let model = self.model.read(cx);
        let session = match self.to {
            Some(To::Session(id)) => model.session(id).cloned(),
            _ => None,
        };
        let repo = session.as_ref().and_then(|session| model.worktree(session.worktree));
        let repo = repo.map(|worktree| worktree.repo.clone()).unwrap_or_default();
        let write = div().flex_1().min_w_0().child(self.input.clone());
        let line = composing().py_2().items_center().gap_2();
        let body = match &session {
            None => bar(line.child(write).child(action)),
            Some(session) => {
                let engine = self.engine.clone();
                let attached = !self.tray.read(cx).files().is_empty();
                let working = session.status == SessionStatus::Working;
                let hint =
                    if working { || t!(queue.placeholder) } else { || t!(session.placeholder) };
                self.input.update(cx, |input, _| input.turn_into(hint, true));
                let buttons = if working { 3. } else { 2. };
                self.mode.update(cx, |mode, _| mode.fit(self.width < NARROW));
                let pickers =
                    self.engine.read(cx).width(window, cx) + self.mode.read(cx).width(window, cx);
                let controls = 38. * buttons + 44. + pickers;
                let room = (self.width - 48.).min(TEXT_W) - controls;
                let text = self.input.read(cx).text();
                if attached || text.contains('\n') || text_width(text, window) > room {
                    let side = div().flex_1().min_w_0().flex().justify_end().gap_1();
                    let side = side.child(self.mode.clone()).child(engine);
                    composer((self.input.clone(), &self.tray), side.into_any_element(), action, cx)
                } else {
                    let add = Tray::button(&self.tray).ml(px(ICON_IN));
                    let engine = div().min_w_0().child(engine);
                    let mode = self.mode.clone();
                    bar(line.child(add).child(write).child(mode).child(engine).child(action))
                }
            }
        };
        let body = body
            .text_size(TITLE)
            .line_height(px(22.))
            .capture_action(cx.listener(Self::recall))
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)));
        match session {
            Some(session) => {
                let locked = self.locked(&session, cx).map(|why| {
                    let card = modes::jailed(&why).w_full().max_w(px(TEXT_W));
                    div().w_full().flex().justify_center().px_6().pt_2().child(card)
                });
                let of = (session.engine.backend, repo.as_path());
                let body = commands::attach(&self.commands, of, body, window, cx);
                div().flex_none().w_full().flex().flex_col().children(locked).child(body)
            }
            None => body.key_context("Composer"),
        }
    }
}

pub fn can_receive(model: &Model, session: &Session) -> bool {
    use WorktreeError::*;
    let worktree = model.worktree(session.worktree);
    let gone = |w: &Worktree| matches!(w.can_enter(), Err(Gone | NoFolder | OfJob(_) | Retiring));
    model.can(session.id).say && worktree.is_some_and(|w| !gone(w))
}

fn can_write(model: &Model, session: &Session) -> bool {
    let enter = model.worktree(session.worktree).is_some_and(|w| w.can_enter().is_ok());
    model.online() && (enter || !session.status.waiting())
}

fn composing() -> Div {
    card()
        .w_full()
        .max_w(px(TEXT_W))
        .pl_4()
        .pr_2()
        .flex()
        .rounded(px(RADIUS_MATRIX_CARD))
        .border_color(COLOR_BORDER_STRONG)
        .shadow_md()
}

pub fn composer(
    (input, tray): (Entity<TextInput>, &Entity<Tray>),
    under: AnyElement,
    action: impl IntoElement,
    cx: &App,
) -> Div {
    let add = Tray::button(tray).ml(px(ICON_IN));
    let foot = div().flex().items_center().gap_2().child(add).child(under).child(action);
    let attached = !tray.read(cx).files().is_empty();
    let body = composing().pt_3p5().pb_2().flex_col().gap_2();
    bar(body.when(attached, |d| d.child(tray.clone())).child(input).child(foot))
}

fn bar(body: Div) -> Div {
    div().flex_none().w_full().flex().justify_center().px_6().pb_4().pt_2().child(body)
}
