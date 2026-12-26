use gpui::{
    AnyElement, Context, Entity, EventEmitter, Focusable, SharedString, Window, div, prelude::*, px,
};
use stardust_core::{Pause, Queue, QueueChange, Queued, SessionId};
use stardust_texts::t;

use super::{
    Dismiss, act, composer::Send, conversation::TEXT_W, input::TextInput, watch, widgets::*,
};
use crate::{
    model::{Changes, Model},
    text::{live, reveal},
    theme::*,
};

const FOLDS: usize = 3;
const MAX_H: f32 = 220.;
const MAX_SHARE: f32 = 0.25;

pub struct Left;

struct Editing {
    session: SessionId,
    message: u32,
    before: String,
    input: Entity<TextInput>,
}

pub struct QueuePanel {
    model: Entity<Model>,
    editing: Option<Editing>,
    unfolded: Option<SessionId>,
}

impl EventEmitter<Left> for QueuePanel {}

impl QueuePanel {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::TALK | Changes::STATUS | Changes::VIEW, cx);
        cx.subscribe(&model, |this, _, changes: &Changes, cx| {
            if changes.intersects(Changes::TALK) {
                this.sync(cx);
            }
        })
        .detach();
        Self { model, editing: None, unfolded: None }
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else { return };
        let open = self.model.read(cx).open.as_ref();
        let queue = open.filter(|o| o.id == editing.session).and_then(|o| o.queue.as_ref());
        let here = |queue: &Queue| queue.messages().iter().any(|m| m.id == editing.message);
        if queue.is_none_or(here) {
            return;
        }
        let Some(Editing { session, before, input, .. }) = self.editing.take() else { return };
        let text = input.read(cx).text().trim().to_owned();
        if !text.is_empty() && text != before {
            act(&self.model, cx, |m| {
                m.give_back(session, text);
                m.inform(live!(queue.gone));
            });
        }
        cx.emit(Left);
        cx.notify();
    }

    fn edit(&mut self, queued: &Queued, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.model.read(cx).open.as_ref().map(|open| open.id) else { return };
        let (message, before) = (queued.id, queued.text.clone());
        let input = cx.new(|cx| {
            let mut input = TextInput::new(|| t!(session.placeholder), 6, cx).bare();
            input.set_text(before.clone(), cx);
            input
        });
        window.focus(&input.focus_handle(cx), cx);
        self.editing = Some(Editing { session, message, before, input });
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(Editing { session, message, before, input }) = &self.editing else { return };
        let (session, message) = (*session, *message);
        let text = input.read(cx).text().trim().to_owned();
        let change = QueueChange::Edit { message, text: text.clone() };
        if text == *before || act(&self.model, cx, |m| m.change_queue(session, change)) {
            self.leave(cx);
        }
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        cx.emit(Left);
        cx.notify();
    }

    fn toggle(&mut self, session: SessionId, cx: &mut Context<Self>) {
        self.unfolded = if self.unfolded == Some(session) { None } else { Some(session) };
        cx.notify();
    }

    fn head(
        &self,
        session: SessionId,
        queue: &Queue,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let online = self.model.read(cx).online();
        let count = queue.messages().len();
        let (icon, color) = match queue.paused() {
            Some(_) => ("alert", COLOR_ACCENT_STARLIGHT),
            None => ("queued", COLOR_TEXT_MUTED),
        };
        let line = div().flex_1().min_w_0().min_h(px(38.)).pl_4().flex().items_center().gap_2();
        let line = line.child(glyph(icon, 15., color));
        let title = if count >= FOLDS {
            let label = t!(queue.count, n = count);
            let detail = queue.paused().map_or(t!(queue.first).to_owned(), reason);
            let detail = muted().flex_1().min_w_0().child(detail);
            let detail = if shown { detail.line_clamp(3) } else { detail.truncate() };
            let arrow = if shown { "chevron-up" } else { "chevron" };
            line.id("fold-queue")
                .tab_index(0)
                .cursor_pointer()
                .rounded(px(RADIUS_NODE_CARD))
                .border_1()
                .border_color(gpui::transparent_black())
                .hover(|s| s.bg(veil(0.05)))
                .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
                .aria_label(label.clone())
                .aria_expanded(shown)
                .child(div().flex_none().child(label))
                .child(detail)
                .child(div().flex_none().pr_2().child(glyph(arrow, 14., COLOR_TEXT_MUTED)))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(session, cx)))
                .into_any_element()
        } else {
            let text = match queue.paused() {
                Some(Pause::NotSent { .. }) | None => None,
                Some(_) => Some(t!(queue.unsent, n = count)),
            };
            let text = match (queue.paused(), text) {
                (Some(why), Some(unsent)) => format!("{} {unsent}", reason(why)),
                (Some(why), None) => reason(why),
                (None, _) => t!(queue.going, n = count),
            };
            let body = div().flex_1().min_w_0().line_clamp(3).child(text);
            let body = body.when(queue.paused().is_none(), |d| d.text_color(COLOR_TEXT_MUTED));
            line.child(body).into_any_element()
        };
        let resume = queue.paused().map(|_| {
            let resume = button("resume-queue", t!(queue.resume), Look::Soft, online);
            resume.on_click(cx.listener(move |this, _, _, cx| {
                if online {
                    act(&this.model, cx, |m| m.change_queue(session, QueueChange::Resume));
                    cx.emit(Left);
                }
            }))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .child(title)
            .children(resume.map(|resume| div().flex_none().py_1().pr_2().child(resume)))
            .into_any_element()
    }

    fn message(
        &self,
        session: SessionId,
        queued: &Queued,
        (first, online): (bool, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = queued.id;
        let line = div()
            .flex_none()
            .pl_4()
            .pr_2()
            .py_1()
            .flex()
            .gap_2()
            .when(!first, |d| d.border_t_1())
            .border_color(COLOR_BORDER_SUBTLE);
        let same = |editing: &&Editing| (editing.session, editing.message) == (session, id);
        if let Some(editing) = self.editing.as_ref().filter(same) {
            let save = icon_button("save-queued", "check", t!(queue.save), Look::Soft, online);
            let leave = icon_button("leave-queued", "close", t!(queue.leave), Look::Ghost, true);
            return line
                .key_context("Composer")
                .on_action(cx.listener(|this, _: &Send, _, cx| this.save(cx)))
                .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.leave(cx)))
                .items_end()
                .child(div().flex_1().min_w_0().py_1().child(editing.input.clone()))
                .child(save.on_click(cx.listener(move |this, _, _, cx| {
                    if online {
                        this.save(cx);
                    }
                })))
                .child(leave.on_click(cx.listener(|this, _, _, cx| this.leave(cx))))
                .into_any_element();
        }
        let names: Vec<_> = queued.files.iter().map(|file| reveal(&file.name)).collect();
        let text = reveal(queued.text.trim());
        let body = div()
            .flex_1()
            .min_w_0()
            .py_1()
            .flex()
            .flex_col()
            .when(!text.is_empty(), |d| d.child(div().line_clamp(2).child(text)))
            .when(!names.is_empty(), |d| {
                let names: SharedString = names.join(", ").into();
                let icon = glyph("file", 13., COLOR_TEXT_MUTED);
                let line = muted().text_size(SMALL).flex().items_center().gap_1();
                d.child(line.child(icon).child(div().min_w_0().truncate().child(names)))
            });
        let kept = queued.clone();
        let edit = icon_button(("edit-queued", id), "edit", t!(queue.edit), Look::Ghost, online);
        let remove =
            icon_button(("remove-queued", id), "trash", t!(queue.remove), Look::Ghost, online);
        line.items_start()
            .child(body)
            .child(edit.on_click(cx.listener(move |this, _, window, cx| {
                if online {
                    this.edit(&kept, window, cx);
                }
            })))
            .child(remove.on_click(cx.listener(move |this, _, _, cx| {
                if online {
                    let change = QueueChange::Remove { message: id };
                    act(&this.model, cx, |m| m.change_queue(session, change));
                    cx.emit(Left);
                }
            })))
            .into_any_element()
    }
}

fn reason(why: &Pause) -> String {
    match why {
        Pause::Failed => t!(queue.failed).into(),
        Pause::Stopped => t!(queue.stopped).into(),
        Pause::Limit => t!(queue.limit).into(),
        Pause::Closed => t!(queue.closed).into(),
        Pause::NotSent { failure } => {
            t!(queue.not_sent, error = stardust_texts::failure(failure))
        }
    }
}

fn folded(count: usize, unfolded: bool, editing: bool) -> bool {
    count >= FOLDS && !unfolded && !editing
}

impl Render for QueuePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let online = model.online();
        let open = model.open.as_ref();
        let found = open.and_then(|open| Some((open.id, open.queue.clone()?)));
        let Some((session, queue)) = found.filter(|(_, queue)| !queue.is_empty()) else {
            return div();
        };
        let count = queue.messages().len();
        let editing = self.editing.as_ref().is_some_and(|editing| editing.session == session);
        let shown = !folded(count, self.unfolded == Some(session), editing);
        let head = self.head(session, &queue, shown, cx);
        let listed = queue.messages().iter().enumerate().filter(|_| shown);
        let messages: Vec<_> =
            listed.map(|(ix, m)| self.message(session, m, (ix == 0, online), cx)).collect();
        let height = px(MAX_H).min(window.viewport_size().height * MAX_SHARE);
        let list = div().id("queue").max_h(height).overflow_y_scroll().flex().flex_col();
        let list = list.when(shown, |d| d.border_t_1().border_color(COLOR_BORDER_SUBTLE));
        let panel = card().w_full().max_w(px(TEXT_W)).flex().flex_col().text_size(TEXT);
        let panel = panel.line_height(LINE).child(head).child(list.children(messages));
        div().flex_none().w_full().flex().justify_center().px_6().pt_2().child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_queue_folds_until_it_is_opened_or_edited() {
        assert!([1, 2].iter().all(|count| !folded(*count, false, false)));
        assert!(folded(3, false, false) && folded(20, false, false));
        assert!(!folded(3, true, false) && !folded(3, false, true));
    }
}
