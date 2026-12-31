pub mod bar;
mod doubts;
pub mod findings;
mod moves;
mod preview;
mod tabs;
mod typing;

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui::{
    Action, App, Background, Bounds, ClipboardItem, Context, CursorStyle, DispatchPhase, Div,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    HitboxBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba,
    ScrollEvent, ShapedLine, SharedString, Subscription, Task, TextAlign, TextRun, UTF16Selection,
    Window, actions, canvas, div, fill, font, point, prelude::*, size,
};
use stardust_core::SessionId;
use stardust_texts::t;

use self::{
    bar::{Ask, Bar},
    findings::{Flag, Told},
    preview::Preview,
    typing::{Closed, Pair},
};
use super::{
    Dismiss, OpenWindow, ToggleChanges, act,
    context_menu::{ContextMenu, OpenMenu},
    desk::Desk,
    dismissal::Dismissal,
    drag::{Dragged, draggable},
    input::{
        Backspace, Copy, Cut, Delete, DeleteWord, Move, Newline, Paste, PasteText, Redo, SelectAll,
        Undo,
    },
    shortcuts::shortcut,
    widgets::*,
};
use crate::{
    editors,
    files::{self, Reach, Root, Trouble},
    ink::{Code, Colors, Ink, Splice, clip},
    lines::Way,
    model::{Changes, Model, View},
    page::{Lines, Page},
    review::Review,
    settings::{Reading, Settings},
    sheet::{Fresh, Matches, Sheet},
    syntax::Spans,
    text::{clean, reveal},
    theme::*,
};
pub use moves::Moving;
pub use preview::OpenSection;
pub use typing::is_for_text;

const PAD: f32 = 20.;
const GAP: usize = 2;
const PULL_EVERY: Duration = Duration::from_millis(30);
const QUICK_BYTES: usize = 128 * 1024;
const NAME_CHARS: usize = 60;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct OpenFile {
    pub root: Root,
    pub path: PathBuf,
    pub lines: Option<Lines>,
}

actions!(
    file_view,
    [
        Find,
        GoToLine,
        Next,
        Previous,
        NextFile,
        PreviousFile,
        CloseFile,
        Save,
        Indent,
        Outdent,
        LeaveText,
        LeaveBack,
        ToggleComment,
        Up,
        Down,
        Duplicate,
        DuplicateUp,
        DeleteNextWord,
        SwitchReading,
    ]
);

struct Doc {
    id: usize,
    root: Root,
    path: PathBuf,
    reach: Reach,
    sheet: Sheet,
    ink: Option<Ink<Code>>,
    loading: Option<Task<()>>,
    wrapping: Option<Task<()>>,
    saving: Option<Task<()>>,
    closing: bool,
    held: bool,
    preview: Option<Entity<Preview>>,
    paced: Option<f64>,
    section: Option<String>,
    closers: Vec<usize>,
}

struct Painted {
    top: Pixels,
    number: Option<ShapedLine>,
    text: ShapedLine,
    quads: Vec<(Bounds<Pixels>, Background)>,
    flag: Option<Flag>,
}

pub struct FileView {
    desk: Desk,
    focus: FocusHandle,
    docs: Vec<Doc>,
    active: usize,
    next_id: usize,
    room: f32,
    compared: bool,
    last: HashMap<SessionId, usize>,
    width: usize,
    bounds: Bounds<Pixels>,
    bar: Bar,
    awake: bool,
    watching: Option<Task<()>>,
    dragging: bool,
    mouse: Point<Pixels>,
    pull: Option<Task<()>>,
    asking: Option<usize>,
    leaving: Vec<usize>,
    menu: Option<(Entity<ContextMenu>, Subscription)>,
    reading: Reading,
    review: Option<(Root, Arc<Review>)>,
    tags: Vec<(Bounds<Pixels>, usize)>,
    told: Option<Told>,
    dismissing: Option<Entity<Dismissal>>,
    pairs: bool,
    pair: Option<Pair>,
    stuck: bool,
    closed: Vec<Closed>,
}

pub struct Shown(pub Option<(Root, PathBuf)>);

impl EventEmitter<Shown> for FileView {}

pub struct Touched;

impl EventEmitter<Touched> for FileView {}

pub struct Saved;

impl EventEmitter<Saved> for FileView {}

pub fn folder(model: &Model) -> Option<Root> {
    let path = match model.view {
        View::Session(id) => &model.worktree(model.session(id)?.worktree)?.path,
        View::Project(id) => &model.project(id)?.repo,
        _ => return None,
    };
    Some(Root::new(path))
}

fn compared(model: &Model) -> bool {
    model.open_one().is_some_and(|(_, open)| open.diff.is_some())
}

impl Doc {
    fn settle(&mut self, change: impl FnOnce(&mut Sheet)) {
        let kept = self.paced == Some(self.sheet.top) && !self.sheet.is_moving();
        change(&mut self.sheet);
        if kept {
            self.paced = Some(self.sheet.top);
        }
    }

    fn in_editor(&self) -> editors::Ask {
        let page = self.sheet.page.as_ref();
        let line = page.map(|(page, _)| page.line_of(self.sheet.head) + 1);
        let line = line.or(self.sheet.aim_line().map(|line| line + 1));
        let (root, path) = (self.root.clone(), self.path.clone());
        editors::Ask { root, path, reach: self.reach, line }
    }

    fn has_failed(&self) -> bool {
        let sheet = &self.sheet;
        sheet.dirty() && (sheet.conflict.is_some() || sheet.unsaved.is_some())
    }

    fn name(&self, path: &Path) -> String {
        clean(&path.to_string_lossy(), NAME_CHARS)
    }
}

impl Focusable for FileView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileView {
    pub fn new(desk: Desk, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&desk.model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                this.sit(cx);
                this.watch(cx);
                cx.notify();
            }
            let compared = compared(model.read(cx));
            if this.compared != compared {
                this.compared = compared;
                cx.notify();
            }
        })
        .detach();
        let Settings { markdown, pairs_off, .. } = Settings::load();
        Self {
            desk,
            focus: cx.focus_handle().tab_stop(true),
            docs: vec![],
            active: 0,
            next_id: 0,
            room: 0.,
            compared: false,
            last: HashMap::new(),
            width: 0,
            bounds: Bounds::default(),
            bar: Bar::new(cx),
            awake: false,
            watching: None,
            dragging: false,
            mouse: Point::default(),
            pull: None,
            asking: None,
            leaving: vec![],
            menu: None,
            reading: markdown,
            review: None,
            tags: vec![],
            told: None,
            dismissing: None,
            pairs: !pairs_off,
            pair: None,
            stuck: false,
            closed: vec![],
        }
    }

    pub fn wake(&mut self, awake: bool, cx: &mut Context<Self>) {
        if self.awake != awake {
            self.awake = awake;
            self.watch(cx);
        }
    }

    pub fn open(
        &mut self,
        ask: &OpenFile,
        beside: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let full = ask.root.join(&ask.path);
        let known = self.docs.iter().position(|doc| doc.root.join(&doc.path) == full);
        let ix = known.unwrap_or_else(|| {
            self.next_id += 1;
            self.docs.push(Doc {
                id: self.next_id,
                root: ask.root.clone(),
                path: ask.path.clone(),
                reach: Reach::Project,
                sheet: Sheet::default(),
                ink: None,
                loading: None,
                wrapping: None,
                saving: None,
                closing: false,
                held: false,
                preview: None,
                paced: None,
                section: None,
                closers: vec![],
            });
            self.docs.len() - 1
        });
        if let Some(lines) = &ask.lines {
            self.docs[ix].sheet.go(lines);
        }
        self.room = beside.unwrap_or(self.room);
        match beside {
            Some(_) => act(&self.desk.model, cx, Model::open_beside),
            None => self.desk.show(cx),
        }
        self.width = self.columns(window, cx);
        self.switch(ix, window, cx);
    }

    pub fn fill(&mut self, room: f32, cx: &mut Context<Self>) {
        if self.room != room {
            self.room = room;
            cx.notify();
        }
    }

    pub fn open_in(&self, root: &Root) -> usize {
        self.docs.iter().filter(|doc| doc.root == *root).count()
    }

    fn sit(&mut self, cx: &mut Context<Self>) {
        let Some((id, root)) = self.desk.beside(cx).zip(self.desk.folder(cx)) else { return };
        let last = self.last.get(&id);
        let known = self.docs.iter().position(|doc| Some(&doc.id) == last && doc.root == root);
        match known {
            Some(ix) if ix != self.active => self.seat(ix, cx),
            Some(_) => {}
            None => self.stay_in(&root, cx),
        }
    }

    fn seat(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.rest();
        self.active = ix;
        let id = self.doc().map(|doc| doc.id);
        self.asking = self.asking.filter(|asked| Some(*asked) == id);
        if self.asking.is_none() {
            self.leaving.clear();
        }
        (self.dragging, self.pull) = (false, None);
        if let Some(sheet) = self.sheet_mut() {
            sheet.marked = None;
        }
        self.bar.matches = Matches::default();
        self.find(false, cx);
        self.watch(cx);
        cx.notify();
    }

    pub fn is_empty(&self) -> bool {
        self.doc().is_none()
    }

    pub fn stay_in(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.doc().is_none_or(|doc| doc.root != *root) {
            let known = self.docs.iter().rposition(|doc| doc.root == *root);
            self.seat(known.unwrap_or(self.docs.len()), cx);
        }
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        let preview = self.doc().and_then(|doc| doc.preview.as_ref());
        self.focus.contains_focused(window, cx)
            || preview.is_some_and(|p| p.focus_handle(cx).contains_focused(window, cx))
    }

    pub fn in_editor(&self) -> Option<editors::Ask> {
        self.doc().map(Doc::in_editor)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn doc(&self) -> Option<&Doc> {
        self.docs.get(self.active)
    }

    fn sheet(&self) -> Option<&Sheet> {
        self.doc().map(|doc| &doc.sheet)
    }

    fn sheet_mut(&mut self) -> Option<&mut Sheet> {
        self.docs.get_mut(self.active).map(|doc| &mut doc.sheet)
    }

    fn rest(&self) {
        if let Some(ink) = self.doc().and_then(|doc| doc.ink.as_ref()) {
            ink.stop();
        }
    }

    fn switch(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bar.open = self.bar.open.filter(|ask| *ask == Ask::Text);
        self.seat(ix.min(self.docs.len().saturating_sub(1)), cx);
        let model = self.desk.model.read(cx);
        if let (View::Session(id), Some(doc)) = (model.view, self.doc())
            && folder(model).as_ref() == Some(&doc.root)
        {
            self.last.insert(id, doc.id);
        }
        cx.emit(self.shown());
        if let Some(doc) = self.doc() {
            window.focus(&self.focus, cx);
            let sheet = &doc.sheet;
            if sheet.page.is_none() && sheet.trouble.is_none() && doc.loading.is_none() {
                self.load(doc.id, cx);
            }
        }
    }

    fn tabbed(&self, cx: &App) -> Vec<usize> {
        let only = self.desk.beside(cx).and_then(|_| self.desk.folder(cx));
        let shown = |doc: &Doc| only.as_ref().is_none_or(|root| doc.root == *root);
        (0..self.docs.len()).filter(|ix| shown(&self.docs[*ix])).collect()
    }

    fn shown(&self) -> Shown {
        Shown(self.doc().map(|doc| (doc.root.clone(), doc.path.clone())))
    }

    fn next(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.tabbed(cx);
        let at = tabs.iter().position(|ix| *ix == self.active).unwrap_or(tabs.len());
        if !tabs.is_empty() {
            let to = (at as isize + by).rem_euclid(tabs.len() as isize);
            self.switch(tabs[to as usize], window, cx);
        }
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.docs.get(ix) {
            Some(doc) if doc.sheet.dirty() => {
                self.asking = Some(doc.id);
                self.switch(ix, window, cx);
            }
            _ => self.remove(ix, window, cx),
        }
    }

    fn remove(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.docs.len() {
            let none = self.is_empty();
            let gone = self.docs.remove(ix);
            self.remember(&gone);
            cx.emit(Touched);
            if !self.desk.is_own()
                && self.open_in(&gone.root) == 0
                && self.desk.folder(cx) == Some(gone.root)
            {
                let beside = self.desk.beside(cx).is_some();
                act(&self.desk.model, cx, Model::close_beside);
                if beside {
                    self.active = self.docs.len();
                    return cx.notify();
                }
            }
            if none {
                self.active = self.docs.len();
                return cx.notify();
            }
            let next = self.active - (ix < self.active) as usize;
            let tabs = self.tabbed(cx);
            let near = tabs.iter().rfind(|ix| **ix <= next).or(tabs.first());
            self.switch(near.copied().unwrap_or(next), window, cx);
        }
    }

    fn load(&mut self, id: usize, cx: &mut Context<Self>) {
        let width = self.width;
        let found = self.docs.iter_mut().find(|doc| doc.id == id);
        let Some(doc) = found.filter(|doc| !doc.held) else { return };
        let (root, path, reach) = (doc.root.clone(), doc.path.clone(), doc.reach);
        let old = doc.sheet.page.as_ref().map(|(page, _)| page.clone());
        let ink = doc.ink.as_ref().map(|ink| (ink.source(), ink.colors()));
        let aim = doc.sheet.aim_line();
        let before = doc.sheet.spots();
        let spots = before.clone();
        let read = cx.background_spawn(async move {
            let stamp = root.stamp(&path, reach);
            let text = root.read_now(&path, reach);
            let reading = text.map(|text| Fresh::of(text, old.as_deref(), &spots, width));
            let fresh = reading.as_ref().ok().and_then(|(_, fresh)| fresh.as_ref());
            let code = fresh.and_then(|fresh| {
                let line = aim.unwrap_or_else(|| fresh.top_line());
                let code = Code::of(&fresh.page, &path)?;
                let colors = match ink {
                    Some((old, colors)) => colors.follow(&old, &code, line),
                    None => Colors::first(&code, line),
                };
                Some((code, colors))
            });
            (stamp, reading, code)
        });
        doc.loading = Some(cx.spawn(async move |this, cx| {
            let (stamp, reading, code) = read.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.docs.iter().position(|doc| doc.id == id) else { return };
                let doc = &mut this.docs[ix];
                doc.loading = None;
                let news = doc.sheet.receive(stamp, reading, &before);
                if news.replaced {
                    doc.wrapping = None;
                    doc.closers.clear();
                    doc.ink = code.map(|(code, colors)| Ink::with(code, colors));
                    if ix == this.active {
                        this.bar.matches = Matches::default();
                        this.find(false, cx);
                    }
                }
                if news.replaced || news.trouble {
                    cx.notify();
                }
                if news.touched {
                    this.touched(cx);
                }
                this.watch(cx);
            });
        }));
    }

    fn touched(&self, cx: &mut Context<Self>) {
        cx.emit(Touched);
        cx.notify();
    }

    fn edit(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Sheet) -> Option<(Range<usize>, usize)>,
    ) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let Some(old) = doc.sheet.editable().cloned() else { return };
        let was = doc.sheet.dirty();
        let Some((range, added)) = change(&mut doc.sheet) else { return cx.notify() };
        if let (Some(ink), Some((new, _))) = (&doc.ink, &doc.sheet.page) {
            ink.edit(new.clone(), &Splice::new(&old, new, &range, added));
        }
        doc.closers.retain(|at| *at < range.start || *at >= range.end);
        for at in doc.closers.iter_mut().filter(|at| **at >= range.end) {
            *at = *at - range.len() + added;
        }
        self.stuck = false;
        doc.wrapping = None;
        let reading = doc.loading.take().is_some();
        let turned = was != doc.sheet.dirty();
        self.bar.matches.shift(&range, added);
        if self.bar.open == Some(Ask::Text) {
            self.find(false, cx);
        }
        if reading {
            self.watch(cx);
        }
        if turned { self.touched(cx) } else { cx.notify() }
    }

    fn write(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.edit(cx, |sheet| Some((range.clone(), sheet.write(range, text)?)));
    }

    fn write_here(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(range) = self.sheet().map(Sheet::selected) {
            self.write(range, text, cx);
        }
    }

    fn erase(&mut self, to: impl FnOnce(&Page, usize) -> usize, cx: &mut Context<Self>) {
        if let Some(range) = self.sheet().and_then(|sheet| sheet.erasing(to)) {
            self.write(range, "", cx);
        }
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        self.copy(cx);
        if self.sheet().is_some_and(|sheet| sheet.anchor != sheet.head) {
            self.write_here("", cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let Some(text) = text.and_then(|text| self.sheet()?.pasted(&text)) {
            self.seal();
            self.write_here(&text, cx);
            self.seal();
        }
    }

    fn seal(&mut self) {
        if let Some(sheet) = self.sheet_mut() {
            sheet.seal();
        }
    }

    pub fn unsaved(&self) -> Vec<String> {
        let name = |doc: &Doc| doc.name(doc.path.file_name().unwrap_or_default().as_ref());
        self.docs.iter().filter(|doc| doc.sheet.dirty()).map(name).collect()
    }

    pub fn is_unsaved(&self, path: &Path) -> bool {
        self.docs.iter().any(|d| d.sheet.dirty() && d.root.join(&d.path) == path)
    }

    pub fn unsaved_in(&self, root: &Root) -> bool {
        self.docs.iter().any(|doc| doc.sheet.dirty() && doc.root == *root)
    }

    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for ix in 0..self.docs.len() {
            self.save(ix, false, window, cx);
        }
    }

    pub fn show_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.docs.iter().position(Doc::has_failed);
        if let Some(ix) = ix.or(self.docs.iter().position(|doc| doc.sheet.dirty())) {
            self.desk.show(cx);
            self.switch(ix, window, cx);
        }
    }

    pub fn has_failed(&self) -> bool {
        self.docs.iter().any(Doc::has_failed)
    }

    pub fn is_saving(&self) -> bool {
        self.docs.iter().any(|doc| doc.saving.is_some())
    }

    fn save(&mut self, ix: usize, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let free = |doc: &&mut Doc| doc.saving.is_none() && !doc.held;
        let Some(doc) = self.docs.get_mut(ix).filter(free) else { return };
        let Some(saving) = doc.sheet.save(force) else { return };
        doc.loading = None;
        let id = doc.id;
        let (root, path, reach) = (doc.root.clone(), doc.path.clone(), doc.reach);
        let write = cx.background_spawn(async move {
            let text = &saving.page.text;
            let saved = root.save_now(&path, reach, text, saving.known);
            let saved = saved.map(|stamp| (stamp, files::digest(text)));
            (saving, saved)
        });
        doc.saving = Some(cx.spawn_in(window, async move |this, cx| {
            let (saving, saved) = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(ix) = this.docs.iter().position(|doc| doc.id == id) else { return };
                let doc = &mut this.docs[ix];
                doc.saving = None;
                let done = saved.is_ok();
                let closing = std::mem::take(&mut doc.closing) && done;
                doc.sheet.saved(&saving, saved);
                if closing && !doc.sheet.dirty() {
                    this.close_and_go_on(ix, window, cx);
                }
                this.watch(cx);
                this.touched(cx);
                if done {
                    cx.emit(Saved);
                }
            });
        }));
        self.watch(cx);
        cx.notify();
    }

    fn adopt(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.docs.get_mut(self.active) {
            doc.sheet.adopt();
            let id = doc.id;
            self.load(id, cx);
        }
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        self.watching = None;
        let viewing = self.desk.shown(cx) || self.desk.beside(cx).is_some();
        if !viewing {
            self.rest();
        }
        if !self.awake || !viewing {
            return;
        }
        let resting = |doc: &&Doc| doc.loading.is_none() && doc.saving.is_none() && !doc.held;
        let Some(doc) = self.doc().filter(resting) else { return };
        let (id, stamp) = (doc.id, doc.sheet.stamp);
        let changed = doc.root.changed(&doc.path, doc.reach, stamp, cx);
        self.watching = Some(cx.spawn(async move |this, cx| {
            changed.await;
            let _ = this.update(cx, |this, cx| this.load(id, cx));
        }));
    }

    fn fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.width = self.columns(window, cx);
        let width = self.width;
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let Some((page, rows)) = &doc.sheet.page else { return };
        if rows.width == width || doc.wrapping.is_some() {
            return;
        }
        if page.text.len() <= QUICK_BYTES {
            let rows = page.wrap(width);
            return doc.settle(|sheet| sheet.rewrap(rows));
        }
        let (id, page) = (doc.id, page.clone());
        let wrap = cx.background_spawn(async move { page.wrap(width) });
        doc.wrapping = Some(cx.spawn(async move |this, cx| {
            let rows = wrap.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(doc) = this.docs.iter_mut().find(|doc| doc.id == id) {
                    doc.wrapping = None;
                    doc.settle(|sheet| sheet.rewrap(rows));
                    cx.notify();
                }
            });
        }));
    }

    fn height(&self) -> f64 {
        self.bounds.size.height.to_f64() / code_row().to_f64()
    }

    fn travel(&mut self, Move(motion, extend): &Move, cx: &mut Context<Self>) {
        let height = (self.height() as usize).saturating_sub(1).max(1);
        self.stuck = false;
        if let Some(sheet) = self.sheet_mut() {
            sheet.travel(*motion, *extend, height);
            cx.notify();
        }
    }

    fn scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        self.roll(-ev.delta.pixel_delta(code_row()).y, cx);
    }

    fn roll(&mut self, by: Pixels, cx: &mut Context<Self>) {
        let (by, height) = (by.to_f64() / code_row().to_f64(), self.height());
        if self.sheet_mut().is_some_and(|sheet| sheet.roll(by, height)) {
            cx.notify();
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        match self.sheet().and_then(Sheet::copied) {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn hit(&self, position: Point<Pixels>, window: &Window) -> Option<usize> {
        let sheet = self.sheet()?;
        let (page, rows) = sheet.page.as_ref()?;
        let down = (position.y - self.bounds.top()).to_f64() / code_row().to_f64();
        let row = ((sheet.top + down).max(0.) as usize).min(rows.len() - 1);
        let range = page.row(rows, row);
        let line = shape(reveal(&page.text[range]), COLOR_TEXT_PRIMARY, window);
        let x = position.x - self.bounds.left() - gutter(page, window);
        Some(page.hit(rows, row, line.closest_index_for_x(x.max(px(0.)))))
    }

    fn press(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if let Some(line) = self.tagged(ev.position) {
            return self.tell(Some(line), cx);
        }
        let Some(at) = self.hit(ev.position, window) else { return };
        if let Some(sheet) = self.sheet_mut() {
            sheet.press(at, ev.click_count, ev.modifiers.shift);
        }
        (self.dragging, self.mouse) = (ev.click_count == 1, ev.position);
        cx.notify();
    }

    fn drag(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        self.mouse = ev.position;
        self.stretch(window, cx);
        if self.pull.is_none() && self.outside() != px(0.) {
            self.pull = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(PULL_EVERY).await;
                    let pulled = this.update_in(cx, |this, window, cx| this.pull(window, cx));
                    if !pulled.unwrap_or(false) {
                        break;
                    }
                }
            }));
        }
    }

    fn stretch(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mut mouse = self.mouse;
        mouse.y = mouse.y.min(self.bounds.bottom() - px(1.)).max(self.bounds.top());
        let Some(at) = self.hit(mouse, window) else { return };
        if self.sheet_mut().is_some_and(|sheet| sheet.stretch(at)) {
            cx.notify();
        }
    }

    fn outside(&self) -> Pixels {
        let below = (self.mouse.y - self.bounds.bottom()).max(px(0.));
        below + (self.mouse.y - self.bounds.top()).min(px(0.))
    }

    fn pull(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let outside = self.outside();
        if !self.dragging || outside == px(0.) {
            self.pull = None;
            return false;
        }
        self.roll((outside * 0.5).max(px(-120.)).min(px(120.)), cx);
        self.stretch(window, cx);
        true
    }

    fn lay(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<Painted> {
        self.bounds = bounds;
        let height = self.height();
        let flagged = self.flagged();
        let pair = if self.focus.is_focused(window) { self.matching() } else { None };
        let Some(doc) = self.docs.get_mut(self.active) else { return vec![] };
        doc.settle(|sheet| sheet.place(height));
        let (sheet, ink) = (&doc.sheet, &doc.ink);
        let Some((page, rows)) = &sheet.page else { return vec![] };
        let (selected, focused) = (sheet.selected(), self.focus.is_focused(window));
        let mark = sheet.marked_lines();
        let left = bounds.left() + gutter(page, window);
        let char_w = char_width(window);
        let first = sheet.top as usize;
        let last = ((sheet.top + height).ceil() as usize).min(rows.len());
        if let Some(ink) = ink
            && first < last
        {
            let line = |row| page.line_of(rows.start_of(row));
            ink.look(line(first)..line(last - 1) + 1, cx.entity_id(), cx);
        }
        let paint = |row: usize| {
            let range = page.row(rows, row);
            let top = bounds.top() + code_row() * (row as f64 - sheet.top) as f32;
            let line = page.line_of(range.start);
            let spans = ink.as_ref().map(|ink| ink.line(line)).unwrap_or_default();
            let text = dyed(&page.text[range.clone()], &spans, range.start - page.start_of(line));
            let text = shape_runs(text, window);
            let marked = mark.as_ref().is_some_and(|mark| mark.contains(&range.start));
            let number = page.number(rows, row).map(|n| {
                let color = if marked { COLOR_TEXT_PRIMARY } else { COLOR_SYNTAX_COMMENT };
                shape(format!("{n:>0$}", page.digits()), color, window)
            });
            let mut quads = vec![];
            if marked {
                let whole =
                    Bounds::new(point(bounds.left(), top), size(bounds.size.width, code_row()));
                quads.push((whole, fade(COLOR_ACCENT_CERENKOV, 0.12).into()));
            }
            let warned = flagged.get(&line);
            if let Some(mark) = warned {
                let whole =
                    Bounds::new(point(bounds.left(), top), size(bounds.size.width, code_row()));
                quads.push((whole, mark.glow()));
            }
            let x = |at: usize| text.x_for_index(page.shown_at(&range, at));
            let mut cover = |part: Range<usize>, color| {
                let (from, to) = (part.start.max(range.start), part.end.min(range.end));
                let breaks =
                    part.end > range.end && page.text[range.end..].starts_with(['\r', '\n']);
                if from < to || (breaks && from == to) {
                    let tail = if breaks { char_w } else { px(0.) };
                    let spot = point(left + x(from), top);
                    quads.push((
                        Bounds::new(spot, size(x(to) - x(from) + tail, code_row())),
                        Background::from(color),
                    ));
                }
            };
            for found in self.bar.matches.within(&range) {
                if found != selected {
                    cover(found, fade(COLOR_SEMANTIC_CHECKPOINT, 0.28));
                }
            }
            for at in pair.into_iter().flatten() {
                cover(at..at + 1, fade(COLOR_TEXT_MUTED, 0.35));
            }
            cover(selected.clone(), fade(COLOR_ACCENT_CERENKOV, 0.35));
            if let Some(marked) = &sheet.marked {
                cover(marked.clone(), fade(COLOR_ACCENT_CERENKOV, 0.18));
            }
            if focused && rows.row_of(sheet.head) == row {
                let spot = point(left + x(sheet.head), top);
                quads.push((
                    Bounds::new(spot, size(code_px(1.5), code_row())),
                    COLOR_ACCENT_CERENKOV.into(),
                ));
            }
            let flag = warned.map(|mark| {
                let part = mark.part(page, line);
                let (from, to) = (part.start.max(range.start), part.end.min(range.end));
                let ends = (part.start >= range.start, part.end <= range.end);
                let part = (from < to).then(|| (left + x(from)..left + x(to), ends.0, ends.1));
                let whole =
                    Bounds::new(point(bounds.left(), top), size(bounds.size.width, code_row()));
                mark.flag(line, part, number.is_some(), left + text.width, whole, window)
            });
            Painted { top, number, text, quads, flag }
        };
        let painted: Vec<_> = (first..last).map(paint).collect();
        self.tags =
            painted.iter().filter_map(|row| row.flag.as_ref()).flat_map(Flag::tags).collect();
        painted
    }

    fn body(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (laid, view) = (cx.entity(), cx.entity());
        let paper = canvas(
            move |bounds, window, cx| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let lines = laid.update(cx, |this, cx| this.lay(bounds, window, cx));
                if laid.read(cx).lags() {
                    window.request_animation_frame();
                }
                let tags = laid.read(cx).tags.iter();
                let tags: Vec<_> = tags
                    .map(|(tag, _)| window.insert_hitbox(*tag, HitboxBehavior::Normal))
                    .collect();
                (hitbox, lines, tags)
            },
            move |bounds, (hitbox, lines, tags), window, cx| {
                window.set_cursor_style(CursorStyle::IBeam, &hitbox);
                for tag in &tags {
                    window.set_cursor_style(CursorStyle::PointingHand, tag);
                }
                let focus = view.read(cx).focus.clone();
                window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
                let digits = view.read(cx).sheet().and_then(|s| Some(s.page.as_ref()?.0.digits()));
                let text = digits.map_or(px(0.), |digits| gutter_width(digits, window));
                for line in lines {
                    for (quad, color) in line.quads {
                        window.paint_quad(fill(quad, color));
                    }
                    let mut paint = |shaped: &ShapedLine, x: Pixels| {
                        let at = point(bounds.left() + x, line.top);
                        let _ = shaped.paint(at, code_row(), TextAlign::Left, None, window, cx);
                    };
                    paint(&line.text, text);
                    if let Some(number) = &line.number {
                        paint(number, code_px(PAD));
                    }
                    if let Some(flag) = &line.flag {
                        flag.paint(window, cx);
                    }
                }
                let (down, moved) = (view.clone(), view.clone());
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                    let left = phase == DispatchPhase::Bubble && ev.button == MouseButton::Left;
                    if left && hitbox.is_hovered(window) {
                        down.update(cx, |this, cx| this.press(ev, window, cx));
                    }
                });
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && moved.read(cx).dragging {
                        moved.update(cx, |this, cx| this.drag(ev, window, cx));
                    }
                });
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                        view.update(cx, |this, _| this.dragging = false);
                    }
                });
            },
        );
        div()
            .id("file")
            .key_context("FileText")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, go: &Move, _, cx| this.travel(go, cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.cut(cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &PasteText, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.edit(cx, |sheet| sheet.turn(true))))
            .on_action(
                cx.listener(|this, _: &Redo, _, cx| this.edit(cx, |sheet| sheet.turn(false))),
            )
            .on_action(cx.listener(|this, _: &Newline, _, cx| this.newline(cx)))
            .on_action(cx.listener(|this, _: &Indent, _, cx| this.indent(cx)))
            .on_action(cx.listener(|this, _: &Outdent, _, cx| this.outdent(cx)))
            .on_action(cx.listener(|this, _: &ToggleComment, _, cx| this.toggle_comment(cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.shift(Way::Up, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.shift(Way::Down, cx)))
            .on_action(cx.listener(|this, _: &Duplicate, _, cx| this.duplicate(Way::Down, cx)))
            .on_action(cx.listener(|this, _: &DuplicateUp, _, cx| this.duplicate(Way::Up, cx)))
            .on_action(|_: &LeaveText, window, cx| window.focus_next(cx))
            .on_action(|_: &LeaveBack, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.backspace(cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.erase(Page::after, cx)))
            .on_action(cx.listener(|this, _: &DeleteWord, _, cx| this.erase(Page::word_before, cx)))
            .on_action(
                cx.listener(|this, _: &DeleteNextWord, _, cx| this.erase(Page::word_after, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if let Some(sheet) = this.sheet_mut() {
                    sheet.select_all();
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, ev, _, cx| this.scroll(ev, cx)))
            .size_full()
            .overflow_hidden()
            .child(paper.size_full())
    }

    fn width_of(&self, window: &Window, cx: &App) -> f32 {
        match self.desk.beside(cx) {
            Some(_) => self.room,
            None => self.desk.width(window),
        }
    }

    fn columns(&self, window: &Window, cx: &App) -> usize {
        let room = self.width_of(window, cx);
        let room = if self.is_split(room, cx) { room / 2. } else { room };
        let room = (px(room) - code_px(2. * PAD)).max(px(0.));
        ((room / char_width(window)) as usize).saturating_sub(GAP)
    }

    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let beside = self.desk.beside(cx).is_some();
        let last = |doc: &Doc| doc.path.file_name().map(|name| name.to_owned());
        let shown = self.tabbed(cx).into_iter().map(|ix| (ix, &self.docs[ix]));
        let tabs = shown.map(|(ix, doc)| {
            let twin = self.docs.iter().any(|d| d.id != doc.id && last(d) == last(doc));
            let folder = doc.path.parent().and_then(Path::file_name).filter(|_| twin);
            let name = last(doc).unwrap_or_else(|| doc.path.clone().into());
            let name = folder.map(PathBuf::from).unwrap_or_default().join(name);
            let close =
                icon_button(("close", doc.id), "close", t!(common.close), Look::Ghost, true)
                    .size(px(20.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(ix, window, cx);
                    }));
            let label = doc.name(&name);
            let carried = Dragged { root: doc.root.clone(), path: doc.path.clone(), folder: false };
            draggable(tab(("tab", doc.id), "", ix == self.active), carried)
                .aria_label(label.clone())
                .child(file_glyph(&doc.path, 16.))
                .child(label)
                .pl_2()
                .pr_1()
                .when(doc.sheet.dirty(), |d| d.child(dot(COLOR_SEMANTIC_CHECKPOINT).ml_1p5()))
                .child(close)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.show_menu(ix, ev.position, window, cx);
                    }),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.switch(ix, window, cx)))
        });
        div()
            .h(px(46.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .when(beside && self.compared, |d| {
                d.child(
                    button("to-changes", t!(changes.title), Look::Soft, true).flex_none().on_click(
                        |_, window, cx| {
                            window.dispatch_action(Box::new(ToggleChanges), cx);
                        },
                    ),
                )
            })
            .child(
                div()
                    .id("tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                icon_button("find", "search", "", Look::Ghost, true)
                    .aria_label(t!(viewer.find, keys = shortcut(&Find, cx)))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.show_bar(Ask::Text, window, cx)),
                    ),
            )
            .when(beside, |d| {
                let apart =
                    icon_button("apart", "window", t!(viewer.other_window), Look::Ghost, true)
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(OpenWindow), cx);
                        });
                let whole = icon_button("whole", "maximize", t!(viewer.whole), Look::Ghost, true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.desk.show(cx);
                        window.focus(&this.focus, cx);
                        cx.emit(this.shown());
                    }));
                let close = dismiss("close-beside").on_click(cx.listener(|this, _, _, cx| {
                    act(&this.desk.model, cx, Model::close_beside);
                }));
                d.child(apart).child(whole).child(close)
            })
    }

    fn content(&self, doc: &Doc, window: &Window, cx: &mut Context<Self>) -> Div {
        let whole = div().flex_1().min_h_0().flex().flex_col();
        let anyway = matches!(doc.sheet.trouble, Some(Trouble::Outside { .. })).then(|| {
            button("anyway", t!(viewer.anyway), Look::Soft, true).on_click(cx.listener(
                |this, _, window, cx| {
                    if let Some(doc) = this.docs.get_mut(this.active) {
                        doc.reach = Reach::Anywhere;
                        let id = doc.id;
                        window.focus(&this.focus, cx);
                        this.load(id, cx);
                    }
                },
            ))
        });
        match (&doc.sheet.page, &doc.sheet.trouble) {
            (Some(_), trouble) => {
                let trouble = trouble.as_ref().map(|trouble| {
                    warning(t!(viewer.stale, why = trouble)).mx_3().mb_2().children(anyway)
                });
                whole
                    .children(trouble)
                    .children(self.doubts(doc, cx))
                    .children(self.refusal(doc, cx))
                    .child(div().flex_1().min_h_0().pb_2().child(self.pages(doc, window, cx)))
            }
            (None, Some(trouble)) => whole
                .track_focus(&self.focus)
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .child(muted().child(trouble.to_string()))
                .children(anyway),
            (None, None) => whole.track_focus(&self.focus).child(placeholder(t!(viewer.reading))),
        }
    }
}

impl Render for FileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window, cx);
        self.pace(cx);
        let view = div()
            .key_context("FileView")
            .size_full()
            .flex()
            .flex_col()
            .on_action(
                cx.listener(|this, _: &Find, window, cx| this.show_bar(Ask::Text, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.show_bar(Ask::Line, window, cx)),
            )
            .on_action(cx.listener(|this, _: &Next, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.next(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, window, cx| this.next(-1, window, cx)))
            .on_action(
                cx.listener(|this, _: &CloseFile, window, cx| this.close(this.active, window, cx)),
            )
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save(this.active, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| {
                this.show_menu(this.active, this.bounds.origin, window, cx);
            }))
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
            .on_action(cx.listener(|this, _: &SwitchReading, window, cx| {
                this.read_as(this.reading.next(), window, cx);
            }))
            .on_action(cx.listener(|this, ask: &OpenSection, _, cx| this.open_section(ask, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                this.leaving.clear();
                if this.asking.take().is_some() {
                    return cx.notify();
                }
                if this.told.take().is_some() {
                    return cx.notify();
                }
                match this.bar.open {
                    Some(_) => this.hide_bar(window, cx),
                    None => cx.propagate(),
                }
            }));
        let beside = self.desk.beside(cx).is_some();
        let some = beside || !self.docs.is_empty();
        let view = view.when(some, |view| view.child(self.tabs(cx)));
        let Some(doc) = self.doc() else {
            let choose = placeholder(t!(viewer.choose));
            return view.child(div().flex_1().min_h_0().child(choose));
        };
        view.child(self.place(doc, cx))
            .children(self.asks(cx))
            .children(self.whole_file(doc, cx))
            .children(self.told(doc, window, cx))
            .child(self.content(doc, window, cx))
    }
}

impl EntityInputHandler for FileView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let sheet = self.sheet()?;
        let (page, _) = sheet.passage()?;
        let range = sheet.utf8(&range);
        actual.replace(sheet.utf16(&range));
        Some(page.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let sheet = self.sheet().filter(|sheet| sheet.editable().is_some())?;
        let reversed = sheet.head < sheet.anchor;
        Some(UTF16Selection { range: sheet.utf16(&sheet.selected()), reversed })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sheet) = self.sheet_mut() {
            sheet.select_utf16(&range);
            cx.notify();
        }
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let (page, passage) = self.sheet()?.passage()?;
        Some(page.text[passage].encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let sheet = self.sheet()?;
        sheet.marked.as_ref().map(|range| sheet.utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sheet) = self.sheet_mut() {
            sheet.marked = None;
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if range.is_none() && self.type_pair(text, cx) {
            return;
        }
        if let Some(range) = self.sheet().map(|sheet| sheet.written(range)) {
            self.write(range, text, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = self.sheet().map(|sheet| sheet.written(range)) {
            self.edit(cx, |sheet| Some((range.clone(), sheet.compose(range, text, selected)?)));
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let sheet = self.sheet()?;
        let at = sheet.utf8(&range).start;
        let (page, rows) = sheet.page.as_ref()?;
        let row = rows.row_of(at);
        let range = page.row(rows, row);
        let line = shape(reveal(&page.text[range.clone()]), COLOR_TEXT_PRIMARY, window);
        let x = gutter(page, window) + line.x_for_index(page.shown_at(&range, at));
        let y = code_row() * (row as f64 - sheet.top) as f32;
        Some(Bounds::new(self.bounds.origin + point(x, y), size(px(1.), code_row())))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.hit(point, window)?;
        Some(self.sheet()?.utf16(&(at..at)).start)
    }
}

fn char_width(window: &Window) -> Pixels {
    let font = window.text_system().resolve_font(&font(mono()));
    window.text_system().ch_advance(font, code_text()).unwrap_or(code_px(8.))
}

fn gutter(page: &Page, window: &Window) -> Pixels {
    gutter_width(page.digits(), window)
}

fn gutter_width(digits: usize, window: &Window) -> Pixels {
    code_px(PAD) + char_width(window) * (digits + GAP) as f32
}

fn shape(text: String, color: Rgba, window: &Window) -> ShapedLine {
    let runs = vec![run(text.len(), color)];
    shape_runs((text, runs), window)
}

fn shape_runs((text, runs): (String, Vec<TextRun>), window: &Window) -> ShapedLine {
    window.text_system().shape_line(SharedString::from(text), code_text(), &runs, None)
}

fn dyed(row: &str, spans: &Spans, from: usize) -> (String, Vec<TextRun>) {
    let (mut text, mut runs, mut at) = (String::new(), vec![], 0);
    let mut put = |part: &str, color| {
        if !part.is_empty() || row.is_empty() {
            let shown = reveal(part);
            runs.push(run(shown.len(), color));
            text.push_str(&shown);
        }
    };
    for (range, tint) in clip(spans, from..from + row.len()) {
        put(&row[at..range.start], COLOR_TEXT_PRIMARY);
        put(&row[range.clone()], tint.color());
        at = range.end;
    }
    put(&row[at..], COLOR_TEXT_PRIMARY);
    (text, runs)
}

fn run(len: usize, color: Rgba) -> TextRun {
    TextRun {
        len,
        font: font(mono()),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}
