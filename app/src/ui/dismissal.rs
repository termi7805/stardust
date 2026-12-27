use std::path::PathBuf;

use gpui::{Context, Entity, EventEmitter, Focusable, Task, Window, div, prelude::*};
use stardust_texts::t;

use super::{input::TextInput, widgets::*};
use crate::{files::Root, review::Finding, rules::NewDismissal, theme::*};

pub struct Dismissal {
    root: Root,
    base: String,
    id: String,
    path: PathBuf,
    reason: Entity<TextInput>,
    step: Step,
}

pub enum Ended {
    Kept,
    Dismissed,
}

enum Step {
    Asking,
    Sending(#[expect(dead_code)] Task<()>),
    Failed(String),
    Done,
}

impl EventEmitter<Ended> for Dismissal {}

impl Dismissal {
    pub fn new(
        (root, base): (Root, String),
        (id, path): (String, PathBuf),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reason = cx.new(|cx| TextInput::new(|| t!(findings.reason), 3, cx));
        cx.observe(&reason, |_, _, cx| cx.notify()).detach();
        window.focus(&reason.focus_handle(cx), cx);
        Self { root, base, id, path, reason, step: Step::Asking }
    }

    pub fn is(&self, finding: &Finding) -> bool {
        finding.id.as_ref() == Some(&self.id) && finding.path == self.path
    }

    pub fn is_sending(&self) -> bool {
        matches!(self.step, Step::Sending(_))
    }

    pub fn is_done(&self) -> bool {
        matches!(self.step, Step::Done)
    }

    pub fn trouble(&self) -> Option<&str> {
        match &self.step {
            Step::Failed(reason) => Some(reason),
            _ => None,
        }
    }

    fn can_send(&self, cx: &Context<Self>) -> bool {
        let written = !self.reason.read(cx).text().trim().is_empty();
        written && matches!(self.step, Step::Asking | Step::Failed(_))
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let new = NewDismissal {
            id: self.id.clone(),
            path: self.path.clone(),
            reason: self.reason.read(cx).text().trim().to_owned(),
            base: self.base.clone(),
        };
        let root = self.root.clone();
        let done = cx.background_spawn(async move { new.write(root.path()) });
        self.step = Step::Sending(cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                this.step = match done {
                    Ok(()) => Step::Done,
                    Err(snag) => Step::Failed(snag.to_string()),
                };
                if this.is_done() {
                    cx.emit(Ended::Dismissed);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Dismissal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = div().flex().flex_col().gap_2();
        if self.is_done() {
            return form.child(muted().child(t!(findings.dismissed)));
        }
        let busy = self.is_sending();
        let label = if busy { t!(findings.dismissing) } else { t!(findings.dismiss) };
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        form.child(self.reason.clone())
            .child(muted().text_size(SMALL).child(t!(findings.reason_note)))
            .children(self.trouble().map(fault))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("keep-finding", t!(common.cancel), Look::Ghost, !busy).on_click(
                        cx.listener(move |_, _, _, cx| {
                            if !busy {
                                cx.emit(Ended::Kept);
                            }
                        }),
                    ))
                    .child(
                        button("send-dismissal", label, look, self.can_send(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
    }
}
