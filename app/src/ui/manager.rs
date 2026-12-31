use std::path::PathBuf;

use gpui::{
    App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, Stateful,
    Window, div, prelude::*,
};
use stardust_core::{JobId, NodeStatus, SessionId, Worktree, run::Id};
use stardust_texts::t;

use super::{
    Confirm, FixFindings, FocusNext, FocusPrevious, NewSession, ToggleTerminal, act,
    context_menu::Choice,
    editor,
    explorer::OpenFolder,
    reviews::reviews,
    terminals::{Asks, Terminals},
    widgets::*,
};
use crate::{
    editors::Ask,
    files::Root,
    model::{Changes, Deed, Loss, Model, View, runs},
    talk::Session,
    text::live,
    theme::*,
};

const QUESTION_W: f32 = 440.;

pub struct Renaming(pub SessionId);

#[derive(Clone, Copy, PartialEq)]
enum About {
    Session(SessionId, Deed),
    Job(JobId, Loss),
    Terminal,
}

struct Question {
    about: About,
    no: FocusHandle,
    yes: FocusHandle,
    back: Option<FocusHandle>,
}

pub struct Manager {
    model: Entity<Model>,
    terminals: Entity<Terminals>,
    question: Option<Question>,
}

impl EventEmitter<Renaming> for Manager {}

pub fn start_again(model: &Entity<Model>, session: &Session, window: &mut Window, cx: &mut App) {
    let place = (session.worktree, Some(session.engine.clone()));
    act(model, cx, |m| {
        m.place = Some(place);
        m.carried = m.held(session.id).filter(|held| held.own).map(|held| held.mode);
    });
    window.dispatch_action(Box::new(NewSession), cx);
}

impl Manager {
    pub fn new(
        model: Entity<Model>,
        terminals: Entity<Terminals>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe_in(&terminals, window, |this, _, _: &Asks, window, cx| {
            this.ask(About::Terminal, window, cx);
        })
        .detach();
        cx.subscribe_in(&model, window, |this, model, changes: &Changes, window, cx| {
            if changes.intersects(Changes::COPIED)
                && let Some(text) = model.update(cx, |m, _| m.copied.take())
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            if changes.intersects(Changes::JOBS | Changes::VIEW) {
                this.follow(window, cx);
            }
            if changes.intersects(Changes::SESSIONS | Changes::STATUS) {
                this.recheck(window, cx);
            }
        })
        .detach();
        Self { model, terminals, question: None }
    }

    pub fn choices(
        &self,
        id: SessionId,
        wanted: fn(Deed) -> bool,
        cx: &mut Context<Self>,
    ) -> Vec<Vec<Choice>> {
        let model = self.model.read(cx);
        let here = model.on(View::Session(id));
        let session = model.session(id);
        let here = here && session.is_some_and(|session| !session.archived);
        let in_place = session.and_then(|s| model.worktree(s.worktree)).is_some_and(|w| w.in_place);
        let choice = |deed: Deed| {
            let (icon, label) = match deed {
                Deed::Open => ("link", t!(explorer.open)),
                Deed::Files => ("files", t!(session.see_files)),
                Deed::Editor => ("code", t!(editor.open)),
                Deed::Terminal => ("terminal", t!(session.terminal)),
                Deed::Again if in_place => ("plus", t!(session.same_folder)),
                Deed::Again => ("plus", t!(session.same_worktree)),
                Deed::Review => ("dome", t!(reviews.ask)),
                Deed::Rename => ("edit", t!(explorer.rename)),
                Deed::Stop => ("stop", t!(session.stop)),
                Deed::Start => ("play", t!(serving.start_it)),
                Deed::Halt => ("stop", t!(serving.stop_it)),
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
        let mut groups: Vec<Vec<_>> = groups
            .map(|group| group.into_iter().filter(|deed| wanted(*deed)).map(choice).collect())
            .collect();
        if here && reviews(&self.model, cx).read(cx).to_fix(id).is_some() {
            groups[0].push(Choice::new("dome", t!(fixes.ask_all), |window, cx| {
                window.dispatch_action(Box::new(FixFindings), cx);
            }));
        }
        groups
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
            (Deed::Editor, Some(_), Some(root)) => {
                editor::open(Ask::folder(root), &self.model, cx);
            }
            (Deed::Terminal, Some(_), _) => {
                act(&self.model, cx, |m| m.visit(id));
                window.dispatch_action(Box::new(ToggleTerminal), cx);
            }
            (Deed::Again, Some(session), _) => start_again(&self.model, &session, window, cx),
            (Deed::Review, Some(_), _) => {
                reviews(&self.model, cx).update(cx, |reviews, cx| reviews.ask(id, cx));
            }
            (Deed::Rename, Some(_), _) => cx.emit(Renaming(id)),
            (_, Some(_), _) if deed.asks() => self.ask(About::Session(id, deed), window, cx),
            _ => self.manage(id, deed, cx),
        }
    }

    fn manage(&self, id: SessionId, deed: Deed, cx: &mut Context<Self>) {
        let closing = self.model.read(cx).closes(id, deed);
        self.terminals.update(cx, |all, cx| all.guard(closing, move |m| m.manage(id, deed), cx));
    }

    fn ask(&mut self, about: About, window: &mut Window, cx: &mut Context<Self>) {
        let handle = || cx.focus_handle().tab_stop(true);
        let (no, yes, back) = (handle(), handle(), window.focused(cx));
        window.focus(&no, cx);
        self.question = Some(Question { about, no, yes, back });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Question> {
        let mut question = self.question.take()?;
        if let Some(back) = question.back.take() {
            window.focus(&back, cx);
        }
        if let About::Job(id, loss) = question.about
            && self.model.read(cx).confirming == Some((id, loss))
        {
            act(&self.model, cx, Model::keep);
        }
        if question.about == About::Terminal {
            self.terminals.update(cx, |all, _| all.withdraw());
        }
        cx.notify();
        Some(question)
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.model.read(cx).confirming.map(|(id, loss)| About::Job(id, loss));
        let shown = self.question.as_ref().map(|question| question.about);
        if wanted == shown {
            return;
        }
        if matches!(shown, Some(About::Job(..))) {
            self.close(window, cx);
        }
        if let Some(about) = wanted {
            self.ask(about, window, cx);
        }
    }

    pub fn withdraw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close(window, cx).is_some()
    }

    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.as_ref().is_some_and(|question| question.about == About::Terminal) {
            self.terminals.update(cx, |all, cx| all.accept(cx));
        }
        let Some(question) = self.close(window, cx) else { return };
        match question.about {
            About::Session(session, deed) => self.manage(session, deed, cx),
            About::Job(job, Loss::Stop) => act(&self.model, cx, |m| m.cancel(job)),
            About::Job(job, Loss::Discard) => act(&self.model, cx, |m| m.discard(job)),
            About::Terminal => {}
        }
    }

    fn recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(About::Session(session, deed)) = self.question.as_ref().map(|q| q.about) else {
            return;
        };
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
        let Question { about, no, yes, .. } = self.question.as_ref()?;
        let paste = *about == About::Terminal && self.terminals.read(cx).is_paste();
        let stay = if paste { t!(common.cancel) } else { t!(common.keep) };
        let danger = Look::Solid(COLOR_SEMANTIC_FAULT);
        let (ask, text, others, label, look) = match *about {
            About::Session(id, deed) => {
                let (ask, text, others, label) = self.about_session(id, deed, cx)?;
                (ask, text, others, label, danger)
            }
            About::Job(id, loss) => {
                let (ask, text, others, label) = self.about_job(id, loss, cx)?;
                (ask, text, others, label, danger)
            }
            About::Terminal => {
                let (ask, text, label, look) = self.terminals.read(cx).question()?;
                (ask, text, None, label, look)
            }
        };
        let choice = |id, label, look, focus: &FocusHandle, run: Reply| -> Stateful<Div> {
            button(id, label, look, true)
                .track_focus(focus)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
                .on_action(cx.listener(move |this, _: &Confirm, window, cx| run(this, window, cx)))
        };
        let back: Reply = |this, window, cx| drop(this.close(window, cx));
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
                        .child(choice("no", stay, Look::Ghost, no, back))
                        .child(choice("yes", label, look, yes, Self::answer)),
                ),
        )
    }

    fn about_job(&self, id: JobId, loss: Loss, cx: &App) -> Option<Asked> {
        let job = self.model.read(cx).job(id)?;
        let name = &job.spec.name;
        let busy = job.nodes.iter().filter(|n| n.status == NodeStatus::Running).count();
        Some(match loss {
            Loss::Stop => (
                t!(job_view.stop_question, name = name),
                t!(job_view.stop_loses, n = busy),
                None,
                t!(job_view.stop),
            ),
            Loss::Discard => {
                let text = if runs(job) { t!(discard.stops) } else { t!(discard.loses) };
                (t!(discard.question, name = name), text.into(), None, t!(discard.confirm))
            }
        })
    }

    fn about_session(&self, id: SessionId, deed: Deed, cx: &App) -> Option<Asked> {
        let model = self.model.read(cx);
        let session = model.session(id)?;
        let (name, worktree) = (&session.title, model.worktree(session.worktree));
        let branch = worktree.map(|w| w.branch.as_str()).unwrap_or_default();
        let others = Some(model.sharing(session)).filter(|n| deed == Deed::Discard && *n > 0);
        Some(match deed {
            Deed::Discard => (
                t!(session.ask_discard, name = name),
                t!(worktree.discard_warning, branch = branch),
                others,
                t!(worktree.discard_confirm),
            ),
            _ => (
                t!(session.ask_delete, name = name),
                match worktree.is_some_and(Worktree::keeps_work) {
                    true => t!(session.delete_keeps, branch = branch),
                    false => t!(session.delete_warning).into(),
                },
                others,
                t!(session.delete_confirm),
            ),
        })
    }
}

type Asked = (String, String, Option<usize>, &'static str);
type Reply = fn(&mut Manager, &mut Window, &mut Context<Manager>);
