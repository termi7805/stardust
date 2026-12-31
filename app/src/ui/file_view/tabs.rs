use gpui::{ClipboardItem, Context, Pixels, Point, Window};
use stardust_texts::t;

use super::{CloseFile, Doc, FileView};
use crate::{
    text::live,
    ui::{
        OpenInEditor, ReopenFile, act,
        context_menu::{Choice, Closed, ContextMenu},
        editor,
        explorer::ShowInTree,
        shortcuts::shortcut,
    },
};

type Run = fn(&mut FileView, usize, &mut Window, &mut Context<FileView>);

impl FileView {
    pub(super) fn show_menu(
        &mut self,
        ix: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.docs.get(ix).map(|doc| doc.id) else { return };
        let others = self.tabbed(cx).len() > 1;
        let choice = |icon, label, run: Run| {
            let this = cx.weak_entity();
            Choice::new(icon, label, move |window, cx| {
                let _ = this.update(cx, |this, cx| run(this, id, window, cx));
            })
        };
        let groups = vec![
            vec![
                choice("close", t!(common.close), |this, id, window, cx| {
                    this.close_all(|doc| doc.id == id, window, cx)
                })
                .keys(shortcut(&CloseFile, cx)),
                choice("close", t!(viewer.close_others), |this, id, window, cx| {
                    this.close_all(|doc| doc.id != id, window, cx)
                })
                .enabled(others),
                choice("close", t!(viewer.close_all), |this, _, window, cx| {
                    this.close_all(|_| true, window, cx)
                }),
                choice("file", t!(viewer.reopen), |_, _, window, cx| {
                    window.dispatch_action(Box::new(ReopenFile), cx);
                })
                .keys(shortcut(&ReopenFile, cx))
                .enabled(self.has_closed()),
            ],
            vec![
                choice("copy", t!(explorer.copy_path), |this, id, _, cx| {
                    if let Some(doc) = this.docs.iter().find(|doc| doc.id == id) {
                        let path = doc.root.join(&doc.path).display().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(path));
                        act(&this.desk.model, cx, |m| m.inform(live!(session.path_copied)));
                    }
                }),
                choice("files", t!(viewer.show_in_tree), |this, id, window, cx| {
                    if let Some(doc) = this.docs.iter().find(|doc| doc.id == id) {
                        let (root, path) = (doc.root.clone(), doc.path.clone());
                        window.dispatch_action(Box::new(ShowInTree { root, path }), cx);
                    }
                }),
                choice("code", t!(editor.open), |this, id, _, cx| {
                    if let Some(doc) = this.docs.iter().find(|doc| doc.id == id) {
                        editor::open(doc.in_editor(), &this.desk.model, cx);
                    }
                })
                .keys(shortcut(&OpenInEditor, cx)),
            ],
        ];
        let menu = ContextMenu::open(at, groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    pub(super) fn close_all(
        &mut self,
        wanted: impl Fn(&Doc) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs = self.tabbed(cx).into_iter().rev().map(|ix| &self.docs[ix]);
        self.leaving = tabs.filter(|doc| wanted(doc)).map(|doc| doc.id).collect();
        self.close_next(window, cx);
    }

    pub(super) fn close_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut leaving = std::mem::take(&mut self.leaving);
        while let Some(id) = leaving.pop() {
            let Some(ix) = self.docs.iter().position(|doc| doc.id == id) else { continue };
            let asks = self.docs[ix].sheet.dirty();
            self.close(ix, window, cx);
            if asks {
                self.leaving = leaving;
                return;
            }
        }
    }

    pub(super) fn close_and_go_on(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaving = std::mem::take(&mut self.leaving);
        self.remove(ix, window, cx);
        self.leaving = leaving;
        self.close_next(window, cx);
    }
}
