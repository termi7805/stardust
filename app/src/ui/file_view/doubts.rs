use gpui::{Context, Div, div, prelude::*, px};
use stardust_texts::t;

use super::{Ask, Doc, FileView, LeaveText};
use crate::{
    sheet::Conflict,
    text::clean,
    theme::*,
    ui::{shortcuts::shortcut, widgets::*},
};

impl FileView {
    fn saver(&self, doc: &Doc, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let sheet = &doc.sheet;
        let enabled = doc.saving.is_none() && sheet.conflict.is_none();
        sheet.dirty().then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(badge(t!(viewer.unsaved), COLOR_SEMANTIC_CHECKPOINT))
                .child(
                    button("save", t!(viewer.save), Look::Soft, enabled)
                        .h(px(24.))
                        .px_2()
                        .text_size(SMALL)
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus, cx);
                            this.save(this.active, false, window, cx);
                        })),
                )
        })
    }

    pub(super) fn doubts(&self, doc: &Doc, cx: &mut Context<Self>) -> Vec<Div> {
        let choice = |id: &'static str, label: &'static str| button(id, label, Look::Soft, true);
        let (sheet, mut doubts) = (&doc.sheet, vec![]);
        if let Some(conflict) = sheet.conflict {
            let gone = conflict == Conflict::Gone;
            let text = if gone { t!(viewer.gone) } else { t!(viewer.changed) };
            let theirs = choice("theirs", t!(viewer.take_theirs)).on_click(cx.listener(
                |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.adopt(cx);
                },
            ));
            let mine = choice("mine", t!(viewer.keep_mine)).on_click(cx.listener(
                |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.save(this.active, true, window, cx);
                },
            ));
            doubts.push(warning(text).children((!gone).then_some(theirs)).child(mine));
        }
        if let Some(why) = &sheet.unsaved {
            doubts.push(warning(t!(viewer.not_saved, why = why)));
        }
        if self.asking == Some(doc.id) {
            let cancel = button("stay", t!(common.cancel), Look::Ghost, true).on_click(
                cx.listener(|this, _, window, cx| {
                    this.asking = None;
                    this.leaving.clear();
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            );
            let anyway = choice("lose", t!(viewer.close_anyway)).on_click(cx.listener(
                |this, _, window, cx| {
                    this.asking = None;
                    this.close_and_go_on(this.active, window, cx);
                },
            ));
            let save = choice("save-close", t!(viewer.save_and_close)).on_click(cx.listener(
                |this, _, window, cx| {
                    this.asking = None;
                    window.focus(&this.focus, cx);
                    if let Some(doc) = this.docs.get_mut(this.active) {
                        doc.closing = true;
                    }
                    this.save(this.active, false, window, cx);
                },
            ));
            let save = sheet.conflict.is_none().then_some(save);
            doubts.push(warning(t!(viewer.closing)).child(cancel).child(anyway).children(save));
        }
        doubts.into_iter().map(|doubt| doubt.mx_3().mb_2()).collect()
    }

    pub(super) fn place(&self, doc: &Doc, cx: &mut Context<Self>) -> Div {
        let path = clean(&short_path(&doc.root.join(&doc.path)), 400);
        let sheet = &doc.sheet;
        let line = sheet.page.as_ref().map(|(page, _)| {
            let label = t!(viewer.place, line = page.line_of(sheet.head) + 1, lines = page.len());
            button("line", label, Look::Ghost, true)
                .h(px(24.))
                .px_2()
                .text_size(SMALL)
                .on_click(cx.listener(|this, _, window, cx| this.show_bar(Ask::Line, window, cx)))
        });
        let lossy = sheet.lossy.then(|| badge(t!(viewer.lossy), COLOR_SEMANTIC_CHECKPOINT));
        let way_out = self.stuck.then(|| t!(viewer.way_out, keys = shortcut(&LeaveText, cx)));
        muted()
            .min_h(px(28.))
            .flex_none()
            .flex_wrap()
            .justify_end()
            .pl_4()
            .pr_3()
            .pb_1()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .child(div().flex_1().min_w_0().truncate().child(path))
            .children(lossy)
            .children(way_out)
            .children(self.readings(doc, cx))
            .children(self.saver(doc, cx))
            .children(line)
    }
}
