use std::{path::PathBuf, sync::Arc};

use gpui::{Action, Context};

use super::{
    Doc, Down, Duplicate, DuplicateUp, FileView, LeaveBack, LeaveText, OpenFile, ToggleComment, Up,
};
use crate::{
    edits::Change,
    files::Root,
    lines::{self, Way},
    page::Page,
    pairs::{self, Typed},
    sheet::Place,
    syntax::Here,
};

const MAX_CLOSED: usize = 50;

pub struct Closed {
    pub root: Root,
    pub path: PathBuf,
    place: Option<Place>,
}

pub type Pair = (Arc<Page>, usize, Option<[usize; 2]>);

pub fn is_for_text(action: &dyn Action) -> bool {
    let all: [&dyn Action; 7] =
        [&ToggleComment, &Up, &Down, &Duplicate, &DuplicateUp, &LeaveText, &LeaveBack];
    all.iter().any(|own| own.partial_eq(action))
}

impl FileView {
    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        self.edit(cx, |sheet| sheet.change(change));
    }

    fn work_out(&self, run: impl FnOnce(&Doc, &Page) -> Option<Change>) -> Option<Change> {
        let doc = self.doc()?;
        run(doc, doc.sheet.editable()?)
    }

    pub(super) fn toggle_comment(&mut self, cx: &mut Context<Self>) {
        let change = self.work_out(|doc, page| {
            let caret = doc.sheet.caret();
            let remark = doc.ink.as_ref()?.remark(lines::first(page, caret))?;
            lines::comment(page, caret, remark)
        });
        change.into_iter().for_each(|change| self.change(change, cx));
    }

    pub(super) fn shift(&mut self, way: Way, cx: &mut Context<Self>) {
        let change = self.work_out(|doc, page| lines::shift(page, doc.sheet.caret(), way));
        change.into_iter().for_each(|change| self.change(change, cx));
    }

    pub(super) fn duplicate(&mut self, way: Way, cx: &mut Context<Self>) {
        let change = self.work_out(|doc, page| lines::duplicate(page, doc.sheet.caret(), way));
        change.into_iter().for_each(|change| self.change(change, cx));
    }

    pub(super) fn indent(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.sheet().and_then(|sheet| sheet.editable()).cloned() else {
            return cx.propagate();
        };
        let many = self.sheet().map(|sheet| sheet.caret());
        match many.filter(|caret| lines::is_many(&page, *caret)) {
            Some(caret) => {
                let change = lines::indent(&page, caret);
                change.into_iter().for_each(|change| self.change(change, cx));
            }
            None => self.write_here(page.indent(), cx),
        }
    }

    pub(super) fn outdent(&mut self, cx: &mut Context<Self>) {
        if self.sheet().and_then(|sheet| sheet.editable()).is_none() {
            return cx.propagate();
        }
        match self.work_out(|doc, page| lines::outdent(page, doc.sheet.caret())) {
            Some(change) => self.change(change, cx),
            None => {
                self.stuck = true;
                cx.notify();
            }
        }
    }

    pub(super) fn newline(&mut self, cx: &mut Context<Self>) {
        let opened = self.work_out(|doc, page| {
            let caret = doc.sheet.caret();
            let alone = self.pairs && caret.anchor == caret.head;
            alone.then(|| pairs::opened(page, caret.head)).flatten()
        });
        if let Some(change) = opened {
            self.change(change, cx);
        } else if let Some(text) = self.sheet().and_then(|sheet| sheet.newline()) {
            self.write_here(&text, cx);
        }
    }

    pub(super) fn backspace(&mut self, cx: &mut Context<Self>) {
        let empty = self.doc().filter(|_| self.pairs).and_then(|doc| {
            let caret = doc.sheet.caret();
            let page = doc.sheet.editable().filter(|_| caret.anchor == caret.head)?;
            pairs::emptied(page, caret.head, &doc.closers)
        });
        match empty {
            Some(range) => self.write(range, "", cx),
            None => self.erase(Page::before, cx),
        }
    }

    pub(super) fn type_pair(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if !self.pairs || !pairs::matters(text) {
            return false;
        }
        if let Some(marked) = self.sheet().and_then(|sheet| sheet.marked.clone()) {
            self.edit(cx, |sheet| Some((marked.clone(), sheet.compose(marked, "", None)?)));
        }
        let Some(doc) = self.doc() else { return false };
        let Some(page) = doc.sheet.editable() else { return false };
        let caret = doc.sheet.caret();
        let here = || doc.ink.as_ref().map_or_else(Here::plain, |ink| ink.here(caret.head));
        let typed = pairs::typed(page, caret, text, &doc.closers, here);
        match typed {
            Some(Typed::Pair(change)) => {
                let at = change.caret.head;
                self.change(change, cx);
                if let Some(doc) = self.docs.get_mut(self.active) {
                    doc.closers.push(at);
                }
            }
            Some(Typed::Around(change)) => self.change(change, cx),
            Some(Typed::Over(at)) => {
                if let Some(doc) = self.docs.get_mut(self.active) {
                    doc.closers.retain(|closer| *closer != at - 1);
                    doc.sheet.move_to(at, false);
                }
                cx.notify();
            }
            None => return false,
        }
        true
    }

    pub fn close_pairs(&mut self, on: bool, cx: &mut Context<Self>) {
        self.pairs = on;
        cx.notify();
    }

    pub(super) fn matching(&mut self) -> Option<[usize; 2]> {
        let doc = self.docs.get(self.active).filter(|_| self.pairs)?;
        let (page, _) = doc.sheet.page.as_ref()?;
        let at = doc.sheet.head;
        if doc.sheet.anchor != at {
            return None;
        }
        let known = |(old, spot, _): &&Pair| Arc::ptr_eq(old, page) && *spot == at;
        if let Some((_, _, found)) = self.pair.as_ref().filter(known) {
            return *found;
        }
        let found = pairs::matching(page, at, |lines| match &doc.ink {
            Some(ink) => ink.paint(lines),
            None => vec![vec![]; lines.len()],
        });
        self.pair = Some((page.clone(), at, found));
        found
    }

    pub(super) fn remember(&mut self, doc: &Doc) {
        let whole = doc.root.join(&doc.path);
        self.closed.retain(|closed| closed.root.join(&closed.path) != whole);
        self.closed.push(Closed {
            root: doc.root.clone(),
            path: doc.path.clone(),
            place: doc.sheet.leave(),
        });
        let extra = self.closed.len().saturating_sub(MAX_CLOSED);
        self.closed.drain(..extra);
    }

    pub fn is_editable(&self) -> bool {
        self.sheet().is_some_and(|sheet| sheet.editable().is_some())
    }

    pub fn has_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    pub fn last_closed(&mut self) -> Option<(OpenFile, Option<Place>)> {
        while let Some(Closed { root, path, place }) = self.closed.pop() {
            let whole = root.join(&path);
            let is_open = self.docs.iter().any(|doc| doc.root.join(&doc.path) == whole);
            if !is_open && whole.is_file() {
                return Some((OpenFile { root, path, lines: None }, place));
            }
        }
        None
    }

    pub fn return_to(&mut self, ask: &OpenFile, place: Option<Place>, cx: &mut Context<Self>) {
        let found = self.docs.iter_mut().find(|doc| doc.root == ask.root && doc.path == ask.path);
        if let Some((doc, place)) = found.zip(place) {
            doc.sheet.return_to(place);
            cx.notify();
        }
    }
}

#[cfg(test)]
impl FileView {
    pub fn seen(&self) -> Option<String> {
        let sheet = self.sheet()?;
        let mut text = sheet.page.as_ref()?.0.text.clone();
        text.insert(sheet.head, '|');
        Some(text)
    }

    pub fn shut(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.close_all(|_| true, window, cx);
    }
}
