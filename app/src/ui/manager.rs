use std::path::PathBuf;

use gpui::{
    App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, Stateful,
    Window, div, prelude::*, px,
};
use stardust_core::{SessionId, Worktree, run::Id};
use stardust_texts::t;

use super::{
    Confirm, FocusNext, FocusPrevious, NewSession, act, context_menu::Choice, explorer::OpenFolder,
    widgets::*,
};
use crate::{
    files::Root,
    model::{Changes, Deed, Model},
    talk::Session,
    text::live,
    theme::*,
};

const QUESTION_W: f32 = 440.;

pub struct Renaming(pub SessionId);

struct Question {
    session: SessionId,
    deed: Deed,
    no: FocusHandle,
    yes: FocusHandle,
    back: Option<FocusHandle>,
}

pub struct Manager {
    model: Entity<Model>,
    question: Option<Question>,
}

impl EventEmitter<Renaming> for Manager {}

pub fn start_again(model: &Entity<Model>, session: &Session, window: &mut Window, cx: &mut App) {
    let place = (session.worktree, Some(session.engine.clone()));
    act(model, cx, |m| m.place = Some(place));
    window.dispatch_action(Box::new(NewSession), cx);
}

impl Manager {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe_in(&model, window, |this, model, changes: &Changes, window, cx| {
            if changes.intersects(Changes::COPIED)
                && let Some(text) = model.update(cx, |m, _| m.copied.take())
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            if changes.intersects(Changes::SESSIONS | Changes::STATUS) {
                this.recheck(window, cx);
            }
        })
        .detach();
        Self { model, question: None }
    }

    pub fn choices(
        &self,
        id: SessionId,
        wanted: fn(Deed) -> bool,
        cx: &mut Context<Self>,
    ) -> Vec<Vec<Choice>> {
        let model = self.model.read(cx);
        let session = model.session(id);
        let in_place = session.and_then(|s| model.worktree(s.worktree)).is_some_and(|w| w.in_place);
        let choice = |deed: Deed| {
            let (icon, label) = match deed {
                Deed::Open => ("link", t!(explorer.open)),
                Deed::Files => ("files", t!(session.see_files)),
                Deed::Again if in_place => ("plus", t!(session.same_folder)),
                Deed::Again => ("plus", t!(session.same_worktree)),
                Deed::Rename => ("edit", t!(explorer.rename)),
                Deed::Stop => ("stop", t!(session.stop)),
                Deed::Archive => ("archive", t!(session.archive)),
                Deed::Unarchive => ("archive", t!(session.unarchive)),
                Deed::Retire => ("folder", t!(session.retire)),
                Deed::Discard => ("alert", t!(session.discard)),
                Deed::Delete => ("trash", t!(session.delete)),
            };
            let this = cx.weak_entity();
            Choice::new(icon, label, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.run(id, deed, window, cx));
            })
            .enabled(model.allows(id, deed))
        };
        let groups = model.deeds(id).into_iter();
        groups
            .map(|group| group.into_iter().filter(|deed| wanted(*deed)).map(choice).collect())
            .collect()
    }

    pub fn subagent_choices(&self, id: SessionId, step: &Id, cx: &App) -> Vec<Vec<Choice>> {
        let choice = |icon, label, run: fn(&mut Model, SessionId, Id)| {
            let (model, step) = (self.model.clone(), step.clone());
            Choice::new(icon, label, move |_, cx| act(&model, cx, |m| run(m, id, step)))
        };
        let open = choice("link", t!(explorer.open), Model::visit_subagent);
        let copy = choice("copy", t!(subagent.copy), Model::copy_subagent);
        vec![vec![open, copy.enabled(self.model.read(cx).online())]]
    }

    fn run(&mut self, id: SessionId, deed: Deed, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let session = model.session(id).filter(|_| model.allows(id, deed)).cloned();
        let folder = session.as_ref().and_then(|session| model.worktree(session.worktree));
        let folder = folder.map(|worktree| Root::new(&worktree.path));
        match (deed, session, folder) {
            (Deed::Files, Some(_), Some(root)) => {
                let folder = OpenFolder { root, path: PathBuf::new() };
                window.dispatch_action(Box::new(folder), cx);
            }
            (Deed::Again, Some(session), _) => start_again(&self.model, &session, window, cx),
            (Deed::Rename, Some(_), _) => cx.emit(Renaming(id)),
            (_, Some(_), _) if deed.asks() => self.ask(id, deed, window, cx),
            _ => act(&self.model, cx, |m| m.manage(id, deed)),
        }
    }

    fn ask(&mut self, id: SessionId, deed: Deed, window: &mut Window, cx: &mut Context<Self>) {
        let handle = || cx.focus_handle().tab_stop(true);
        let (no, yes, back) = (handle(), handle(), window.focused(cx));
        window.focus(&no, cx);
        self.question = Some(Question { session: id, deed, no, yes, back });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Question> {
        let mut question = self.question.take()?;
        if let Some(back) = question.back.take() {
            window.focus(&back, cx);
        }
        cx.notify();
        Some(question)
    }

    pub fn withdraw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close(window, cx).is_some()
    }

    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Question { session, deed, .. }) = self.close(window, cx) {
            act(&self.model, cx, |m| m.manage(session, deed));
        }
    }

    fn recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Question { session, deed, .. }) = self.question else { return };
        if !self.model.read(cx).allows(session, deed) {
            self.close(window, cx);
            act(&self.model, cx, |m| m.fail(live!(session.no_longer)));
        }
        cx.notify();
    }

    fn turn(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Question { no, yes, .. }) = &self.question {
            window.focus(if no.is_focused(window) { yes } else { no }, cx);
        }
    }

    pub fn asked(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Question { session, deed, no, yes, .. } = self.question.as_ref()?;
        let model = self.model.read(cx);
        let session = model.session(*session)?;
        let (name, worktree) = (&session.title, model.worktree(session.worktree));
        let branch = worktree.map(|w| w.branch.as_str()).unwrap_or_default();
        let others = Some(model.sharing(session)).filter(|n| *deed == Deed::Discard && *n > 0);
        let (ask, text, label) = match deed {
            Deed::Discard => (
                t!(session.ask_discard, name = name),
                t!(worktree.discard_warning, branch = branch),
                t!(worktree.discard_confirm),
            ),
            _ => (
                t!(session.ask_delete, name = name),
                match worktree.is_some_and(Worktree::keeps_work) {
                    true => t!(session.delete_keeps, branch = branch),
                    false => t!(session.delete_warning).into(),
                },
                t!(session.delete_confirm),
            ),
        };
        let choice = |id, label, look, focus: &FocusHandle, run: Reply| -> Stateful<Div> {
            button(id, label, look, true)
                .track_focus(focus)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
                .on_action(cx.listener(move |this, _: &Confirm, window, cx| run(this, window, cx)))
        };
        let back: Reply = |this, window, cx| drop(this.close(window, cx));
        let look = Look::Solid(COLOR_SEMANTIC_FAULT);
        Some(
            floating()
                .key_context("Question")
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(window, cx)))
                .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| this.turn(window, cx)))
                .w(px(QUESTION_W))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(ask))
                .child(muted().child(text))
                .children(others.map(|n| {
                    let sign = glyph("alert", 15., COLOR_SEMANTIC_CHECKPOINT);
                    let line = muted().flex().items_center().gap_2().child(sign);
                    line.child(t!(session.shared, n = n))
                }))
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(choice("no", t!(common.keep), Look::Ghost, no, back))
                        .child(choice("yes", label, look, yes, Self::answer)),
                ),
        )
    }
}

type Reply = fn(&mut Manager, &mut Window, &mut Context<Manager>);
