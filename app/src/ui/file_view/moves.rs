use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use gpui::{Context, Window};

use super::{Closed, Doc, FileView, Touched};
use crate::{
    files::Root,
    ink::{Code, Ink},
};

impl Doc {
    fn whole(&self) -> PathBuf {
        self.root.join(&self.path)
    }

    fn loose(mut self) -> Self {
        (self.loading, self.wrapping) = (None, None);
        (self.preview, self.paced, self.closing) = (None, None, false);
        self
    }
}

pub struct Moving {
    docs: Vec<Doc>,
    active: Option<usize>,
    closed: Vec<Closed>,
}

impl FileView {
    fn under(&mut self, root: &Root, path: &Path) -> impl Iterator<Item = &mut Doc> + use<'_> {
        let path = root.join(path);
        self.docs.iter_mut().filter(move |doc| doc.whole().starts_with(&path))
    }

    pub fn unsaved_under(&self, root: &Root, path: &Path) -> bool {
        let path = root.join(path);
        self.docs.iter().any(|doc| doc.sheet.dirty() && doc.whole().starts_with(&path))
    }

    pub fn is_busy(&self, root: &Root, path: &Path) -> bool {
        let path = root.join(path);
        let busy = |doc: &Doc| doc.saving.is_some() || doc.held;
        self.docs.iter().any(|doc| busy(doc) && doc.whole().starts_with(&path))
    }

    pub fn is_open_and_busy(&self, whole: &Path) -> bool {
        let busy = |doc: &Doc| doc.sheet.dirty() || doc.saving.is_some() || doc.held;
        self.docs.iter().any(|doc| busy(doc) && doc.whole() == whole)
    }

    pub fn hold_all(&mut self, files: &HashSet<PathBuf>, cx: &mut Context<Self>) {
        for doc in self.docs.iter_mut().filter(|doc| files.contains(&doc.whole())) {
            (doc.held, doc.loading) = (true, None);
        }
        self.watch(cx);
    }

    pub fn release_all(&mut self, files: &HashSet<PathBuf>, cx: &mut Context<Self>) {
        for doc in self.docs.iter_mut().filter(|doc| files.contains(&doc.whole())) {
            doc.held = false;
        }
        self.reload(cx);
    }

    pub fn give(&mut self, root: &Root, cx: &mut Context<Self>) -> Moving {
        self.rest();
        let active = self.doc().map(|doc| doc.id);
        let mine = |doc: &mut Doc| doc.root == *root;
        let docs: Vec<_> = self.docs.extract_if(.., mine).map(Doc::loose).collect();
        let at = |docs: &[Doc]| docs.iter().position(|doc| Some(doc.id) == active);
        let closed = self.closed.extract_if(.., |closed| closed.root == *root).collect();
        let moving = Moving { active: at(&docs), docs, closed };
        self.seat(at(&self.docs).unwrap_or(self.docs.len()), cx);
        cx.emit(Touched);
        moving
    }

    pub fn receive(&mut self, moving: Moving, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.docs.len();
        self.closed.extend(moving.closed);
        for mut doc in moving.docs {
            self.next_id += 1;
            doc.id = self.next_id;
            self.docs.push(doc);
        }
        if let Some(ix) = moving.active {
            self.switch(first + ix, window, cx);
        }
        cx.emit(Touched);
        cx.notify();
    }

    pub fn hold(&mut self, root: &Root, path: &Path, cx: &mut Context<Self>) {
        for doc in self.under(root, path) {
            (doc.held, doc.loading) = (true, None);
        }
        self.watch(cx);
    }

    pub fn release(&mut self, root: &Root, path: &Path, cx: &mut Context<Self>) {
        self.under(root, path).for_each(|doc| doc.held = false);
        self.reload(cx);
    }

    pub fn moved(&mut self, root: &Root, from: &Path, to: &Path, cx: &mut Context<Self>) {
        let old = root.join(from);
        for doc in self.under(root, from) {
            let whole = follow(&doc.whole(), &old, &root.join(to));
            let name = doc.path.file_name().map(ToOwned::to_owned);
            doc.path = doc.root.inside(&whole).unwrap_or(whole);
            doc.held = false;
            if doc.path.file_name() != name.as_deref() {
                let page = doc.sheet.page.as_ref().map(|(page, _)| page);
                doc.ink = page.and_then(|page| Code::of(page, &doc.path)).map(Ink::new);
            }
        }
        for closed in &mut self.closed {
            let whole = follow(&closed.root.join(&closed.path), &old, &root.join(to));
            closed.path = closed.root.inside(&whole).unwrap_or(whole);
        }
        cx.emit(Touched);
        self.reload(cx);
    }

    pub fn forget(
        &mut self,
        root: &Root,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.doc().map(|doc| doc.id);
        let gone: Vec<_> = self.under(root, path).map(|doc| doc.id).collect();
        self.docs.retain(|doc| !gone.contains(&doc.id) || Some(doc.id) == active);
        let at = self.docs.iter().position(|doc| Some(doc.id) == active);
        self.active = at.unwrap_or(self.docs.len());
        if let Some(ix) = at.filter(|_| active.is_some_and(|id| gone.contains(&id))) {
            self.remove(ix, window, cx);
        }
        cx.emit(Touched);
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        match self.doc().filter(|doc| doc.loading.is_none()).map(|doc| doc.id) {
            Some(id) => self.load(id, cx),
            None => self.watch(cx),
        }
        cx.notify();
    }
}

fn follow(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rest) if rest.as_os_str().is_empty() => to.to_owned(),
        Ok(rest) => to.join(rest),
        Err(_) => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_follows_its_file() {
        let moved = |path: &str| {
            let (from, to) = (Path::new("/r/src"), Path::new("/r/web/src"));
            follow(Path::new(path), from, to).to_string_lossy().replace('\\', "/")
        };
        assert_eq!(moved("/r/src/a/b"), "/r/web/src/a/b");
        assert_eq!(moved("/r/src"), "/r/web/src");
        assert_eq!(moved("/r/src2/a"), "/r/src2/a");
    }
}
