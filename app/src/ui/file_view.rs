use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui::{
    Action, App, Bounds, ClipboardItem, Context, CursorStyle, DispatchPhase, Div,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    HitboxBehavior, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Rgba, ScrollEvent, ShapedLine, SharedString, Task, TextAlign, TextRun, UTF16Selection,
    Window, actions, canvas, div, fill, font, point, prelude::*, px, size,
};
use stardust_core::SessionId;
use stardust_texts::t;

use super::{
    Dismiss, ToggleChanges, act, explorer,
    input::{
        Backspace, Changed, Copy, Cut, Delete, DeleteWord, Newline, Paste, PasteText, SelectAll,
        TextInput,
    },
    shell::center_width,
    widgets::*,
};
use crate::{
    edits::{Caret, Change, Edit, History},
    files::{self, Known, Reach, Refusal, Root, Stamp, Trouble},
    ink::{Code, Colors, Ink, Splice, clip},
    model::{Changes, Model, View},
    page::{Lines, Page, Rows},
    syntax::{Spans, State},
    text::{clean, reveal},
    theme::*,
};

const PAD: Pixels = px(16.);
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

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Top,
    Bottom,
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = file_view, no_json)]
struct Move(Motion, bool);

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
        Undo,
        Redo,
        Indent,
        DeleteNextWord,
    ]
);

pub fn init(cx: &mut App) {
    let (view, text, bar) = (Some("FileView"), Some("FileText"), Some("FileBar > TextInput"));
    cx.bind_keys([
        KeyBinding::new("ctrl-f", Find, view),
        KeyBinding::new("ctrl-l", GoToLine, view),
        KeyBinding::new("f3", Next, view),
        KeyBinding::new("shift-f3", Previous, view),
        KeyBinding::new("ctrl-tab", NextFile, view),
        KeyBinding::new("ctrl-shift-tab", PreviousFile, view),
        KeyBinding::new("ctrl-w", CloseFile, view),
        KeyBinding::new("ctrl-s", Save, view),
        KeyBinding::new("enter", Next, bar),
        KeyBinding::new("shift-enter", Previous, bar),
        KeyBinding::new("ctrl-c", Copy, text),
        KeyBinding::new("ctrl-a", SelectAll, text),
        KeyBinding::new("ctrl-x", Cut, text),
        KeyBinding::new("ctrl-v", Paste, text),
        KeyBinding::new("ctrl-shift-v", PasteText, text),
        KeyBinding::new("ctrl-z", Undo, text),
        KeyBinding::new("ctrl-shift-z", Redo, text),
        KeyBinding::new("ctrl-y", Redo, text),
        KeyBinding::new("backspace", Backspace, text),
        KeyBinding::new("shift-backspace", Backspace, text),
        KeyBinding::new("delete", Delete, text),
        KeyBinding::new("ctrl-backspace", DeleteWord, text),
        KeyBinding::new("ctrl-delete", DeleteNextWord, text),
        KeyBinding::new("enter", Newline, text),
        KeyBinding::new("shift-enter", Newline, text),
        KeyBinding::new("tab", Indent, text),
    ]);
    for (key, extending, motion) in [
        ("left", "shift-left", Motion::Left),
        ("right", "shift-right", Motion::Right),
        ("ctrl-left", "shift-ctrl-left", Motion::WordLeft),
        ("ctrl-right", "shift-ctrl-right", Motion::WordRight),
        ("up", "shift-up", Motion::Up),
        ("down", "shift-down", Motion::Down),
        ("pageup", "shift-pageup", Motion::PageUp),
        ("pagedown", "shift-pagedown", Motion::PageDown),
        ("home", "shift-home", Motion::Home),
        ("end", "shift-end", Motion::End),
        ("ctrl-home", "shift-ctrl-home", Motion::Top),
        ("ctrl-end", "shift-ctrl-end", Motion::Bottom),
    ] {
        cx.bind_keys([
            KeyBinding::new(key, Move(motion, false), text),
            KeyBinding::new(extending, Move(motion, true), text),
        ]);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Bar {
    Find,
    Line,
}

#[derive(Clone, Copy)]
enum Show {
    Near,
    Center,
}

#[derive(Clone, Copy, PartialEq)]
enum Conflict {
    Changed,
    Gone,
}

struct Sheet {
    id: usize,
    root: Root,
    path: PathBuf,
    reach: Reach,
    page: Option<(Arc<Page>, Rows)>,
    lossy: bool,
    trouble: Option<Trouble>,
    stamp: Option<Stamp>,
    aim: Option<Lines>,
    mark: Option<(usize, usize)>,
    anchor: usize,
    head: usize,
    column: Option<usize>,
    top: f64,
    show: Option<Show>,
    loading: Option<Task<()>>,
    wrapping: Option<Task<()>>,
    ink: Option<Ink<Code>>,
    history: History,
    digest: u64,
    conflict: Option<Conflict>,
    adopting: bool,
    saving: Option<Task<()>>,
    unsaved: Option<Trouble>,
    closing: bool,
}

type Fresh = (Arc<Page>, Rows, bool, Vec<usize>, Option<(Arc<Code>, Colors<State>)>);

struct Painted {
    top: Pixels,
    number: Option<ShapedLine>,
    text: ShapedLine,
    quads: Vec<(Bounds<Pixels>, Rgba)>,
}

pub struct FileView {
    model: Entity<Model>,
    focus: FocusHandle,
    sheets: Vec<Sheet>,
    active: usize,
    next_id: usize,
    room: f32,
    compared: bool,
    last: HashMap<SessionId, usize>,
    width: usize,
    bounds: Bounds<Pixels>,
    bar: Option<Bar>,
    query: Entity<TextInput>,
    line: Entity<TextInput>,
    matches: Vec<Range<u32>>,
    finding: Option<Task<()>>,
    awake: bool,
    watching: Option<Task<()>>,
    dragging: bool,
    mouse: Point<Pixels>,
    pull: Option<Task<()>>,
    marked: Option<Range<usize>>,
    asking: Option<usize>,
}

pub struct Shown(pub Option<(Root, PathBuf)>);

impl EventEmitter<Shown> for FileView {}

pub struct Touched;

impl EventEmitter<Touched> for FileView {}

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

impl Sheet {
    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn select(&mut self, range: Range<usize>, show: Show) {
        (self.anchor, self.head) = (range.start, range.end);
        (self.column, self.show) = (None, Some(show));
    }

    fn go(&mut self, lines: &Lines) {
        let Some((page, _)) = &self.page else {
            self.aim = Some(lines.clone());
            return;
        };
        let line = |n: usize| page.start_of(n.clamp(1, page.len()) - 1);
        let (first, last) = (line(*lines.start()), line(*lines.end()));
        self.mark = (*lines.start() <= page.len()).then_some((first, last));
        self.select(first..first, Show::Center);
    }

    fn spots(&self) -> Vec<usize> {
        let top = self.page.as_ref().map_or(0, |(_, rows)| rows.start_of(self.top as usize));
        let mark = self.mark.unwrap_or_default();
        vec![top, self.anchor, self.head, mark.0, mark.1]
    }

    fn rewrap(&mut self, rows: Rows) {
        let Some((_, old)) = &mut self.page else { return };
        let row = rows.row_of(old.start_of(self.top as usize));
        self.top = row as f64 + self.top.fract();
        *old = rows;
    }

    fn replace(&mut self, (page, rows, lossy, moved, ink): Fresh, before: &[usize]) {
        let now = self.spots();
        let first = self.page.is_none();
        let spot = |i: usize| {
            let at = (now[i] + moved[i]).saturating_sub(before[i]).min(page.text.len());
            page.text.floor_char_boundary(at)
        };
        match self.page.as_ref().filter(|_| self.adopting) {
            Some((old, _)) => self.history.record(Edit {
                at: 0,
                removed: old.text.clone(),
                inserted: page.text.clone(),
                before: Caret { anchor: self.anchor, head: self.head },
                composing: false,
            }),
            None => self.history = History::default(),
        }
        self.settle();
        if !first {
            self.top = rows.row_of(spot(0)) as f64 + self.top.fract();
            (self.anchor, self.head) = (spot(1), spot(2));
            self.mark = self.mark.map(|_| (spot(3), spot(4)));
        }
        (self.column, self.lossy, self.wrapping) = (None, lossy, None);
        self.page = Some((page, rows));
        self.ink = ink.map(|(code, colors)| Ink::with(code, colors));
        if let Some(lines) = self.aim.take() {
            self.go(&lines);
        }
    }

    fn target(&self, motion: Motion, extend: bool, height: usize) -> (usize, Option<usize>) {
        let Some((page, rows)) = &self.page else { return (0, None) };
        let (head, selected) = (self.head, self.selected());
        let collapses = !extend && !selected.is_empty();
        let line = page.line(page.line_of(head));
        let vertical = |by: isize| {
            let column = self.column.unwrap_or_else(|| page.column(rows, head));
            let row = rows.row_of(head) as isize + by;
            let to = match row {
                ..0 => 0,
                row if row as usize >= rows.len() => page.text.len(),
                row => page.at_column(rows, row as usize, column),
            };
            (to, Some(column))
        };
        let to = match motion {
            Motion::Up => return vertical(-1),
            Motion::Down => return vertical(1),
            Motion::PageUp => return vertical(-(height as isize)),
            Motion::PageDown => return vertical(height as isize),
            Motion::Left if collapses => selected.start,
            Motion::Right if collapses => selected.end,
            Motion::Left => page.before(head),
            Motion::Right => page.after(head),
            Motion::WordLeft => page.word_before(head),
            Motion::WordRight => page.word_after(head),
            Motion::Home => line.start,
            Motion::End => line.end,
            Motion::Top => 0,
            Motion::Bottom => page.text.len(),
        };
        (to, None)
    }

    fn settle(&mut self) {
        let at = self.history.at();
        self.history.save(at);
        (self.conflict, self.adopting, self.unsaved) = (None, false, None);
    }

    fn dirty(&self) -> bool {
        self.history.dirty() || self.conflict.is_some()
    }

    fn editable(&self) -> Option<&Arc<Page>> {
        self.page.as_ref().map(|(page, _)| page).filter(|_| !self.lossy)
    }

    fn put(&mut self, range: &Range<usize>, text: &str) -> Option<String> {
        let (page, rows) = self.page.as_ref()?;
        if (page.text.len() - range.len() + text.len()) as u64 > files::MAX_BYTES {
            self.unsaved = Some(Trouble::TooBig);
            return None;
        }
        let new = Arc::new(page.edited(range.clone(), text));
        let rows = new.rewrap(rows, page, range, text.len());
        if let Some(ink) = &self.ink {
            ink.edit(new.clone(), &Splice::new(page, &new, range, text.len()));
        }
        let removed = page.text[range.clone()].to_owned();
        self.page = Some((new, rows));
        (self.wrapping, self.mark, self.aim) = (None, None, None);
        (self.adopting, self.unsaved) = (false, None);
        self.top = self.top.max(0.);
        Some(removed)
    }

    fn write(&mut self, range: Range<usize>, text: &str, composing: bool) -> bool {
        let before = Caret { anchor: self.anchor, head: self.head };
        if range.is_empty() && text.is_empty() {
            return false;
        }
        let Some(removed) = self.put(&range, text) else { return false };
        let (at, inserted) = (range.start, text.to_owned());
        self.history.record(Edit { at, removed, inserted, before, composing });
        let end = at + text.len();
        self.select(end..end, Show::Near);
        true
    }

    fn turn(&mut self, change: Option<Change>) -> Option<(Range<usize>, usize)> {
        let Change { range, text, caret } = change?;
        self.put(&range, &text)?;
        self.select(caret.anchor..caret.head, Show::Near);
        Some((range, text.len()))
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
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&model, |this, model, changes, cx| {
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
        cx.observe_window_activation(window, |this, window, cx| {
            this.awake = window.is_window_active();
            this.watch(cx);
        })
        .detach();
        let query = cx.new(|cx| TextInput::new(|| t!(viewer.find_hint), 1, cx).bare());
        cx.subscribe(&query, |this, _, _: &Changed, cx| this.find(true, cx)).detach();
        Self {
            model,
            focus: cx.focus_handle().tab_stop(true),
            sheets: vec![],
            active: 0,
            next_id: 0,
            room: 0.,
            compared: false,
            last: HashMap::new(),
            width: 0,
            bounds: Bounds::default(),
            bar: None,
            query,
            line: cx.new(|cx| TextInput::new(|| t!(viewer.line_hint), 1, cx).bare()),
            matches: vec![],
            finding: None,
            awake: window.is_window_active(),
            watching: None,
            dragging: false,
            mouse: Point::default(),
            pull: None,
            marked: None,
            asking: None,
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
        let known = self.sheets.iter().position(|sheet| sheet.root.join(&sheet.path) == full);
        let ix = known.unwrap_or_else(|| {
            self.next_id += 1;
            self.sheets.push(Sheet {
                id: self.next_id,
                root: ask.root.clone(),
                path: ask.path.clone(),
                reach: Reach::Project,
                page: None,
                lossy: false,
                trouble: None,
                stamp: None,
                aim: None,
                mark: None,
                anchor: 0,
                head: 0,
                column: None,
                top: 0.,
                show: None,
                loading: None,
                wrapping: None,
                ink: None,
                history: History::default(),
                digest: 0,
                conflict: None,
                adopting: false,
                saving: None,
                unsaved: None,
                closing: false,
            });
            self.sheets.len() - 1
        });
        if let Some(lines) = &ask.lines {
            self.sheets[ix].go(lines);
        }
        self.room = beside.unwrap_or(self.room);
        act(&self.model, cx, |m| if beside.is_some() { m.open_beside() } else { m.view_files() });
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
        self.sheets.iter().filter(|sheet| sheet.root == *root).count()
    }

    fn sit(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some((id, root)) = model.file_beside().zip(folder(model)) else { return };
        let last = self.last.get(&id);
        let known = self.sheets.iter().position(|s| Some(&s.id) == last && s.root == root);
        match known {
            Some(ix) if ix != self.active => self.seat(ix, cx),
            Some(_) => {}
            None => self.stay_in(&root, cx),
        }
    }

    fn seat(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.rest();
        self.active = ix;
        let id = self.sheet().map(|sheet| sheet.id);
        self.asking = self.asking.filter(|asked| Some(*asked) == id);
        (self.dragging, self.pull, self.marked) = (false, None, None);
        self.matches.clear();
        self.find(false, cx);
        self.watch(cx);
        cx.notify();
    }

    pub fn is_empty(&self) -> bool {
        self.sheet().is_none()
    }

    pub fn stay_in(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.sheet().is_none_or(|sheet| sheet.root != *root) {
            let known = self.sheets.iter().rposition(|sheet| sheet.root == *root);
            self.seat(known.unwrap_or(self.sheets.len()), cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn sheet(&self) -> Option<&Sheet> {
        self.sheets.get(self.active)
    }

    fn rest(&self) {
        if let Some(ink) = self.sheet().and_then(|sheet| sheet.ink.as_ref()) {
            ink.stop();
        }
    }

    fn switch(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bar = self.bar.filter(|bar| *bar == Bar::Find);
        self.seat(ix.min(self.sheets.len().saturating_sub(1)), cx);
        let model = self.model.read(cx);
        if let (View::Session(id), Some(sheet)) = (model.view, self.sheet())
            && folder(model).as_ref() == Some(&sheet.root)
        {
            self.last.insert(id, sheet.id);
        }
        cx.emit(self.shown());
        if let Some(sheet) = self.sheet() {
            window.focus(&self.focus, cx);
            if sheet.page.is_none() && sheet.trouble.is_none() && sheet.loading.is_none() {
                self.load(sheet.id, cx);
            }
        }
    }

    fn tabbed(&self, cx: &App) -> Vec<usize> {
        let model = self.model.read(cx);
        let only = model.file_beside().and_then(|_| folder(model));
        let shown = |sheet: &Sheet| only.as_ref().is_none_or(|root| sheet.root == *root);
        (0..self.sheets.len()).filter(|ix| shown(&self.sheets[*ix])).collect()
    }

    fn shown(&self) -> Shown {
        Shown(self.sheet().map(|sheet| (sheet.root.clone(), sheet.path.clone())))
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
        match self.sheets.get(ix) {
            Some(sheet) if sheet.dirty() => {
                self.asking = Some(sheet.id);
                self.switch(ix, window, cx);
            }
            _ => self.remove(ix, window, cx),
        }
    }

    fn remove(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.sheets.len() {
            let none = self.is_empty();
            let gone = self.sheets.remove(ix);
            self.marked = None;
            cx.emit(Touched);
            if self.open_in(&gone.root) == 0 && folder(self.model.read(cx)) == Some(gone.root) {
                let beside = self.model.read(cx).file_beside().is_some();
                act(&self.model, cx, Model::close_beside);
                if beside {
                    self.active = self.sheets.len();
                    return cx.notify();
                }
            }
            if none {
                self.active = self.sheets.len();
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
        let Some(sheet) = self.sheets.iter_mut().find(|sheet| sheet.id == id) else { return };
        let (root, path, reach) = (sheet.root.clone(), sheet.path.clone(), sheet.reach);
        let old = sheet.page.as_ref().map(|(page, _)| page.clone());
        let ink = sheet.ink.as_ref().map(|ink| (ink.source(), ink.colors()));
        let aim = sheet.aim.as_ref().map(|lines| lines.start().saturating_sub(1));
        let spots = sheet.spots();
        let before = spots.clone();
        let read = cx.background_spawn(async move {
            let stamp = root.stamp(&path, reach);
            let fresh = root.read_now(&path, reach).map(|text| {
                let digest = files::digest(&text.content);
                if old.as_ref().is_some_and(|old| old.text == text.content) {
                    return (digest, None);
                }
                let page = Page::new(text.content);
                let moved = old.map_or(vec![], |old| old.follow(&page, &spots));
                let rows = page.wrap(width);
                let page = Arc::new(page);
                let top = || moved.first().map_or(0, |at| page.line_of(*at));
                let line = aim.unwrap_or_else(top);
                let ink = Code::of(&page, &path).map(|code| {
                    let colors = match ink {
                        Some((old, colors)) => colors.follow(&old, &code, line),
                        None => Colors::first(&code, line),
                    };
                    (code, colors)
                });
                (digest, Some((page, rows, text.lossy, moved, ink)))
            });
            (stamp, fresh)
        });
        sheet.loading = Some(cx.spawn(async move |this, cx| {
            let (stamp, fresh) = read.await;
            let _ = this.update(cx, |this, cx| {
                let ix = this.sheets.iter().position(|sheet| sheet.id == id);
                let Some(sheet) = ix.map(|ix| &mut this.sheets[ix]) else { return };
                (sheet.stamp, sheet.loading) = (stamp, None);
                let kept = sheet.dirty() && !sheet.adopting;
                let conflict = sheet.conflict;
                let trouble = match fresh {
                    Ok((digest, None)) => {
                        sheet.digest = digest;
                        sheet.settle();
                        None
                    }
                    Ok((digest, Some(_))) if kept => {
                        let same = digest == sheet.digest;
                        sheet.conflict = (!same).then_some(Conflict::Changed);
                        None
                    }
                    Err(Trouble::Missing) if kept => {
                        sheet.conflict = Some(Conflict::Gone);
                        None
                    }
                    Ok((digest, Some(fresh))) => {
                        sheet.replace(fresh, &before);
                        sheet.digest = digest;
                        if ix == Some(this.active) {
                            this.matches.clear();
                            this.find(false, cx);
                        }
                        cx.notify();
                        None
                    }
                    Err(trouble) => Some(trouble),
                };
                let sheet = &mut this.sheets[ix.unwrap_or_default()];
                sheet.adopting = false;
                if sheet.trouble != trouble {
                    sheet.trouble = trouble;
                    cx.notify();
                }
                if sheet.conflict != conflict || kept != sheet.dirty() {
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
        let Some(sheet) = self.sheets.get_mut(self.active) else { return };
        if sheet.editable().is_none() {
            return;
        }
        let was = sheet.dirty();
        let Some((range, added)) = change(sheet) else { return cx.notify() };
        let reading = sheet.loading.take().is_some();
        let turned = was != sheet.dirty();
        self.matches.retain_mut(|found| {
            if found.start as usize >= range.end {
                let moved = |at: u32| (at as usize - range.end + range.start + added) as u32;
                *found = moved(found.start)..moved(found.end);
                return true;
            }
            found.end as usize <= range.start
        });
        if self.bar == Some(Bar::Find) {
            self.find(false, cx);
        }
        if reading {
            self.watch(cx);
        }
        if turned { self.touched(cx) } else { cx.notify() }
    }

    fn write(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.marked = None;
        self.edit(cx, |sheet| {
            sheet.write(range.clone(), text, false).then_some((range, text.len()))
        });
    }

    fn write_here(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(range) = self.sheet().map(Sheet::selected) {
            self.write(range, text, cx);
        }
    }

    fn erase(&mut self, to: impl FnOnce(&Page, usize) -> usize, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet() else { return };
        let Some(page) = sheet.editable() else { return };
        let range = match sheet.selected() {
            selected if selected.is_empty() => {
                let to = to(page, sheet.head);
                sheet.head.min(to)..sheet.head.max(to)
            }
            selected => selected,
        };
        self.write(range, "", cx);
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        self.copy(cx);
        if self.sheet().is_some_and(|sheet| sheet.anchor != sheet.head) {
            self.write_here("", cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let page = self.sheet().and_then(Sheet::editable);
        if let (Some(text), Some(page)) = (text, page) {
            let text = text.replace("\r\n", "\n").replace('\n', page.line_break());
            self.seal();
            self.write_here(&text, cx);
            self.seal();
        }
    }

    fn newline(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet() else { return };
        let Some(page) = sheet.editable() else { return };
        let text = format!("{}{}", page.line_break(), page.margin(sheet.selected().start));
        self.write_here(&text, cx);
    }

    fn indent(&mut self, cx: &mut Context<Self>) {
        match self.sheet().and_then(Sheet::editable).map(|page| page.indent()) {
            Some(indent) => self.write_here(indent, cx),
            None => cx.propagate(),
        }
    }

    fn seal(&mut self) {
        if let Some(sheet) = self.sheets.get_mut(self.active) {
            sheet.history.seal();
        }
    }

    fn turn(&mut self, back: bool, cx: &mut Context<Self>) {
        self.marked = None;
        self.edit(cx, |sheet| {
            let change = if back { sheet.history.undo() } else { sheet.history.redo() };
            sheet.turn(change)
        });
    }

    pub fn unsaved(&self) -> Vec<String> {
        let name = |sheet: &Sheet| sheet.name(sheet.path.file_name().unwrap_or_default().as_ref());
        self.sheets.iter().filter(|sheet| sheet.dirty()).map(name).collect()
    }

    pub fn is_unsaved(&self, path: &Path) -> bool {
        self.sheets.iter().any(|s| s.dirty() && s.root.join(&s.path) == path)
    }

    pub fn unsaved_in(&self, root: &Root) -> bool {
        self.sheets.iter().any(|sheet| sheet.dirty() && sheet.root == *root)
    }

    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for ix in 0..self.sheets.len() {
            self.save(ix, false, window, cx);
        }
    }

    pub fn show_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failed = |s: &Sheet| s.dirty() && (s.conflict.is_some() || s.unsaved.is_some());
        let ix = self.sheets.iter().position(failed);
        if let Some(ix) = ix.or(self.sheets.iter().position(Sheet::dirty)) {
            act(&self.model, cx, Model::view_files);
            self.switch(ix, window, cx);
        }
    }

    pub fn is_saving(&self) -> bool {
        self.sheets.iter().any(|sheet| sheet.saving.is_some())
    }

    fn save(&mut self, ix: usize, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheets.get_mut(ix) else { return };
        let Some(page) = sheet.editable().cloned() else { return };
        if !sheet.dirty() || sheet.saving.is_some() || (sheet.conflict.is_some() && !force) {
            return;
        }
        sheet.history.seal();
        (sheet.loading, sheet.adopting) = (None, false);
        let (id, at) = (sheet.id, sheet.history.at());
        let known = Known { stamp: sheet.stamp, digest: sheet.digest };
        let known = (!force).then_some(known);
        let (root, path, reach) = (sheet.root.clone(), sheet.path.clone(), sheet.reach);
        let write = cx.background_spawn(async move {
            let saved = root.save_now(&path, reach, &page.text, known);
            (saved, files::digest(&page.text))
        });
        sheet.saving = Some(cx.spawn_in(window, async move |this, cx| {
            let (saved, digest) = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let ix = this.sheets.iter().position(|sheet| sheet.id == id);
                let Some((ix, sheet)) = ix.map(|ix| (ix, &mut this.sheets[ix])) else { return };
                sheet.saving = None;
                let closing = std::mem::take(&mut sheet.closing);
                match saved {
                    Ok(stamp) => {
                        sheet.history.save(at);
                        (sheet.stamp, sheet.digest) = (Some(stamp), digest);
                        (sheet.conflict, sheet.unsaved, sheet.trouble) = (None, None, None);
                        if closing && !sheet.dirty() {
                            this.remove(ix, window, cx);
                        }
                    }
                    Err(Refusal::Changed) => sheet.conflict = Some(Conflict::Changed),
                    Err(Refusal::Gone) => sheet.conflict = Some(Conflict::Gone),
                    Err(Refusal::Trouble(trouble)) => sheet.unsaved = Some(trouble),
                }
                this.watch(cx);
                this.touched(cx);
            });
        }));
        self.watch(cx);
        cx.notify();
    }

    fn adopt(&mut self, cx: &mut Context<Self>) {
        if let Some(sheet) = self.sheets.get_mut(self.active) {
            sheet.adopting = true;
            let id = sheet.id;
            self.load(id, cx);
        }
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        self.watching = None;
        let model = self.model.read(cx);
        let viewing = model.viewing || model.file_beside().is_some();
        if !viewing {
            self.rest();
        }
        if !self.awake || !viewing {
            return;
        }
        let resting = |sheet: &&Sheet| sheet.loading.is_none() && sheet.saving.is_none();
        let Some(sheet) = self.sheet().filter(resting) else { return };
        let (id, stamp) = (sheet.id, sheet.stamp);
        let changed = sheet.root.changed(&sheet.path, sheet.reach, stamp, cx);
        self.watching = Some(cx.spawn(async move |this, cx| {
            changed.await;
            let _ = this.update(cx, |this, cx| this.load(id, cx));
        }));
    }

    fn fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.width = self.columns(window, cx);
        let width = self.width;
        let Some(sheet) = self.sheets.get_mut(self.active) else { return };
        let Some((page, rows)) = &sheet.page else { return };
        if rows.width == width || sheet.wrapping.is_some() {
            return;
        }
        if page.text.len() <= QUICK_BYTES {
            let rows = page.wrap(width);
            return sheet.rewrap(rows);
        }
        let (id, page) = (sheet.id, page.clone());
        let wrap = cx.background_spawn(async move { page.wrap(width) });
        sheet.wrapping = Some(cx.spawn(async move |this, cx| {
            let rows = wrap.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(sheet) = this.sheets.iter_mut().find(|sheet| sheet.id == id) {
                    sheet.wrapping = None;
                    sheet.rewrap(rows);
                    cx.notify();
                }
            });
        }));
    }

    fn show_bar(&mut self, bar: Bar, window: &mut Window, cx: &mut Context<Self>) {
        self.bar = Some(bar);
        let input = if bar == Bar::Find { &self.query } else { &self.line }.clone();
        window.focus(&input.focus_handle(cx), cx);
        input.update(cx, |input, cx| input.select_all(&SelectAll, window, cx));
        self.find(false, cx);
        cx.notify();
    }

    fn hide_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bar = None;
        self.matches.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn find(&mut self, jump: bool, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().to_owned();
        let page = self.sheet().and_then(|sheet| Some(sheet.page.as_ref()?.0.clone()));
        let Some(page) = page.filter(|_| self.bar == Some(Bar::Find) && !query.is_empty()) else {
            (self.matches, self.finding) = (vec![], None);
            return cx.notify();
        };
        let found = cx.background_spawn(async move { page.find(&query) });
        self.finding = Some(cx.spawn(async move |this, cx| {
            let matches = found.await;
            let _ = this.update(cx, |this, cx| {
                (this.matches, this.finding) = (matches, None);
                if jump {
                    this.jump(0);
                }
                cx.notify();
            });
        }));
    }

    fn current(&self) -> (usize, bool) {
        let selected = self.sheet().map(Sheet::selected).unwrap_or_default();
        let ix = self.matches.partition_point(|m| (m.start as usize) < selected.start);
        let same = |m: &Range<u32>| (m.start as usize..m.end as usize) == selected;
        (ix, self.matches.get(ix).is_some_and(same))
    }

    fn jump(&mut self, by: isize) {
        let (ix, on) = self.current();
        let len = self.matches.len() as isize;
        if len == 0 {
            return;
        }
        let ix = ix as isize + if by > 0 && !on { 0 } else { by };
        let to = self.matches[ix.rem_euclid(len) as usize].clone();
        if let Some(sheet) = self.sheets.get_mut(self.active) {
            sheet.select(to.start as usize..to.end as usize, Show::Center);
        }
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        match self.bar {
            Some(Bar::Find) => self.jump(by),
            Some(Bar::Line) => {
                let typed = format!(":{}", self.line.read(cx).text().trim());
                if let (_, Some(lines)) = crate::page::split_lines(&typed) {
                    if let Some(sheet) = self.sheets.get_mut(self.active) {
                        sheet.go(&lines);
                    }
                    self.hide_bar(window, cx);
                }
            }
            None => self.show_bar(Bar::Find, window, cx),
        }
        cx.notify();
    }

    fn height(&self) -> f64 {
        self.bounds.size.height.to_f64() / ROW.to_f64()
    }

    fn travel(&mut self, Move(motion, extend): &Move, cx: &mut Context<Self>) {
        let height = (self.height() as usize).saturating_sub(1).max(1);
        let Some(sheet) = self.sheets.get_mut(self.active) else { return };
        let (to, column) = sheet.target(*motion, *extend, height);
        match motion {
            Motion::PageUp => sheet.top -= height as f64,
            Motion::PageDown => sheet.top += height as f64,
            _ => {}
        }
        let anchor = if *extend { sheet.anchor } else { to };
        sheet.history.seal();
        sheet.select(anchor..to, Show::Near);
        sheet.column = column;
        cx.notify();
    }

    fn scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        self.roll(-ev.delta.pixel_delta(ROW).y, cx);
    }

    fn roll(&mut self, by: Pixels, cx: &mut Context<Self>) {
        let height = self.height();
        let Some(sheet) = self.sheets.get_mut(self.active) else { return };
        let Some((_, rows)) = &sheet.page else { return };
        let last = (rows.len() as f64 - height).max(0.);
        let top = (sheet.top + by.to_f64() / ROW.to_f64()).clamp(0., last);
        if top != sheet.top {
            sheet.top = top;
            cx.notify();
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let sheet = self.sheet().and_then(|sheet| Some((&sheet.page.as_ref()?.0, sheet)));
        match sheet {
            Some((page, sheet)) if sheet.anchor != sheet.head => {
                let text = page.text[sheet.selected()].to_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            _ => cx.propagate(),
        }
    }

    fn hit(&self, position: Point<Pixels>, window: &Window) -> Option<usize> {
        let sheet = self.sheet()?;
        let (page, rows) = sheet.page.as_ref()?;
        let down = (position.y - self.bounds.top()).to_f64() / ROW.to_f64();
        let row = ((sheet.top + down).max(0.) as usize).min(rows.len() - 1);
        let range = page.row(rows, row);
        let line = shape(reveal(&page.text[range]), COLOR_TEXT_PRIMARY, window);
        let x = position.x - self.bounds.left() - gutter(page, window);
        Some(page.hit(rows, row, line.closest_index_for_x(x.max(px(0.)))))
    }

    fn press(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(at) = self.hit(ev.position, window) else { return };
        let Some(sheet) = self.sheets.get_mut(self.active) else { return };
        let Some((page, _)) = &sheet.page else { return };
        let line = page.line_of(at);
        let range = match ev.click_count {
            2 => page.word_at(at),
            3.. => page.line(line),
            _ if ev.modifiers.shift => sheet.anchor..at,
            _ => at..at,
        };
        (sheet.anchor, sheet.head) = (range.start, range.end);
        (sheet.mark, sheet.column) = (None, None);
        sheet.history.seal();
        self.marked = None;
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
        if let Some(sheet) = self.sheets.get_mut(self.active).filter(|sheet| sheet.head != at) {
            (sheet.head, sheet.column) = (at, None);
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
        let Some(sheet) = self.sheets.get_mut(self.active) else { return vec![] };
        let Some((page, rows)) = &sheet.page else { return vec![] };
        let row = rows.row_of(sheet.head) as f64;
        match sheet.show.take() {
            Some(Show::Near) => sheet.top = sheet.top.max(row + 1. - height).min(row),
            Some(Show::Center) if row < sheet.top || row + 2. > sheet.top + height => {
                sheet.top = row - (height / 3.).floor();
            }
            _ => {}
        }
        sheet.top = sheet.top.min(rows.len() as f64 - height).max(0.);
        let (selected, focused) = (sheet.selected(), self.focus.is_focused(window));
        let mark = sheet.mark.map(|(first, last)| first..=page.line(page.line_of(last)).end);
        let left = bounds.left() + gutter(page, window);
        let char_w = char_width(window);
        let first = sheet.top as usize;
        let last = ((sheet.top + height).ceil() as usize).min(rows.len());
        if let Some(ink) = &sheet.ink
            && first < last
        {
            let line = |row| page.line_of(rows.start_of(row));
            ink.look(line(first)..line(last - 1) + 1, cx.entity_id(), cx);
        }
        let paint = |row: usize| {
            let range = page.row(rows, row);
            let top = bounds.top() + px(((row as f64 - sheet.top) * ROW.to_f64()) as f32);
            let line = page.line_of(range.start);
            let spans = sheet.ink.as_ref().map(|ink| ink.line(line)).unwrap_or_default();
            let text = dyed(&page.text[range.clone()], &spans, range.start - page.start_of(line));
            let text = shape_runs(text, window);
            let marked = mark.as_ref().is_some_and(|mark| mark.contains(&range.start));
            let number = page.number(rows, row).map(|n| {
                let color = if marked { COLOR_TEXT_PRIMARY } else { COLOR_SYNTAX_COMMENT };
                shape(format!("{n:>0$}", page.digits()), color, window)
            });
            let mut quads = vec![];
            if marked {
                let whole = Bounds::new(point(bounds.left(), top), size(bounds.size.width, ROW));
                quads.push((whole, fade(COLOR_ACCENT_CERENKOV, 0.12)));
            }
            let x = |at: usize| text.x_for_index(page.shown_at(&range, at));
            let mut cover = |part: Range<usize>, color| {
                let (from, to) = (part.start.max(range.start), part.end.min(range.end));
                let breaks =
                    part.end > range.end && page.text[range.end..].starts_with(['\r', '\n']);
                if from < to || (breaks && from == to) {
                    let tail = if breaks { char_w } else { px(0.) };
                    let spot = point(left + x(from), top);
                    quads.push((Bounds::new(spot, size(x(to) - x(from) + tail, ROW)), color));
                }
            };
            let next = self.matches.partition_point(|m| m.end as usize <= range.start);
            let here = self.matches[next..].iter().take_while(|m| (m.start as usize) < range.end);
            for found in here {
                let found = found.start as usize..found.end as usize;
                if found != selected {
                    cover(found, fade(COLOR_SEMANTIC_CHECKPOINT, 0.28));
                }
            }
            cover(selected.clone(), fade(COLOR_ACCENT_CERENKOV, 0.35));
            if let Some(marked) = &self.marked {
                cover(marked.clone(), fade(COLOR_ACCENT_CERENKOV, 0.18));
            }
            if focused && rows.row_of(sheet.head) == row {
                let spot = point(left + x(sheet.head), top);
                quads.push((Bounds::new(spot, size(px(1.5), ROW)), COLOR_ACCENT_CERENKOV));
            }
            Painted { top, number, text, quads }
        };
        (first..last).map(paint).collect()
    }

    fn body(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (laid, view) = (cx.entity(), cx.entity());
        let paper = canvas(
            move |bounds, window, cx| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                (hitbox, laid.update(cx, |this, cx| this.lay(bounds, window, cx)))
            },
            move |bounds, (hitbox, lines), window, cx| {
                window.set_cursor_style(CursorStyle::IBeam, &hitbox);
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
                        let _ = shaped.paint(at, ROW, TextAlign::Left, None, window, cx);
                    };
                    paint(&line.text, text);
                    if let Some(number) = &line.number {
                        paint(number, PAD);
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
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.turn(true, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.turn(false, cx)))
            .on_action(cx.listener(|this, _: &Newline, _, cx| this.newline(cx)))
            .on_action(cx.listener(|this, _: &Indent, _, cx| this.indent(cx)))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.erase(Page::before, cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.erase(Page::after, cx)))
            .on_action(cx.listener(|this, _: &DeleteWord, _, cx| this.erase(Page::word_before, cx)))
            .on_action(
                cx.listener(|this, _: &DeleteNextWord, _, cx| this.erase(Page::word_after, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if let Some(sheet) = this.sheets.get_mut(this.active)
                    && let Some((page, _)) = &sheet.page
                {
                    (sheet.anchor, sheet.head) = (0, page.text.len());
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, ev, _, cx| this.scroll(ev, cx)))
            .size_full()
            .overflow_hidden()
            .child(paper.size_full())
    }

    fn columns(&self, window: &Window, cx: &App) -> usize {
        let room = match self.model.read(cx).file_beside() {
            Some(_) => self.room,
            None => center_width(window) - explorer::WIDTH,
        };
        let room = (room - 2. * f32::from(PAD)).max(0.);
        ((room / f32::from(char_width(window))) as usize).saturating_sub(GAP)
    }

    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let beside = model.file_beside().is_some();
        let last = |sheet: &Sheet| sheet.path.file_name().map(|name| name.to_owned());
        let shown = self.tabbed(cx).into_iter().map(|ix| (ix, &self.sheets[ix]));
        let tabs = shown.map(|(ix, sheet)| {
            let twin = self.sheets.iter().any(|s| s.id != sheet.id && last(s) == last(sheet));
            let folder = sheet.path.parent().and_then(Path::file_name).filter(|_| twin);
            let name = last(sheet).unwrap_or_else(|| sheet.path.clone().into());
            let name = folder.map(PathBuf::from).unwrap_or_default().join(name);
            let close =
                icon_button(("close", sheet.id), "close", t!(common.close), Look::Ghost, true)
                    .size(px(20.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(ix, window, cx);
                    }));
            tab(("tab", sheet.id), sheet.name(&name), ix == self.active)
                .pr_1()
                .when(sheet.dirty(), |d| d.child(dot(COLOR_SEMANTIC_CHECKPOINT).ml_1p5()))
                .child(close)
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
                icon_button("find", "search", t!(viewer.find), Look::Ghost, true).on_click(
                    cx.listener(|this, _, window, cx| this.show_bar(Bar::Find, window, cx)),
                ),
            )
            .when(beside, |d| {
                let whole = icon_button("whole", "maximize", t!(viewer.whole), Look::Ghost, true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        act(&this.model, cx, Model::view_files);
                        window.focus(&this.focus, cx);
                        cx.emit(this.shown());
                    }));
                let close = dismiss("close-beside").on_click(cx.listener(|this, _, _, cx| {
                    act(&this.model, cx, Model::close_beside);
                }));
                d.child(whole).child(close)
            })
    }

    fn saver(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let enabled = sheet.saving.is_none() && sheet.conflict.is_none();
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

    fn doubts(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Vec<Div> {
        let choice = |id: &'static str, label: &'static str| button(id, label, Look::Soft, true);
        let mut doubts = vec![];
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
        if self.asking == Some(sheet.id) {
            let cancel = button("stay", t!(common.cancel), Look::Ghost, true).on_click(
                cx.listener(|this, _, window, cx| {
                    this.asking = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            );
            let anyway = choice("lose", t!(viewer.close_anyway)).on_click(cx.listener(
                |this, _, window, cx| {
                    this.asking = None;
                    this.remove(this.active, window, cx);
                },
            ));
            let save = choice("save-close", t!(viewer.save_and_close)).on_click(cx.listener(
                |this, _, window, cx| {
                    this.asking = None;
                    window.focus(&this.focus, cx);
                    if let Some(sheet) = this.sheets.get_mut(this.active) {
                        sheet.closing = true;
                    }
                    this.save(this.active, false, window, cx);
                },
            ));
            let save = sheet.conflict.is_none().then_some(save);
            doubts.push(warning(t!(viewer.closing)).child(cancel).child(anyway).children(save));
        }
        doubts.into_iter().map(|doubt| doubt.mx_3().mb_2()).collect()
    }

    fn place(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Div {
        let path = clean(&short_path(&sheet.root.join(&sheet.path)), 400);
        let line = sheet.page.as_ref().map(|(page, _)| {
            let label = t!(viewer.place, line = page.line_of(sheet.head) + 1, lines = page.len());
            button("line", label, Look::Ghost, true)
                .h(px(24.))
                .px_2()
                .text_size(SMALL)
                .on_click(cx.listener(|this, _, window, cx| this.show_bar(Bar::Line, window, cx)))
        });
        let lossy = sheet.lossy.then(|| badge(t!(viewer.lossy), COLOR_SEMANTIC_CHECKPOINT));
        muted()
            .h(px(28.))
            .flex_none()
            .pl_4()
            .pr_3()
            .pb_1()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .child(div().flex_1().min_w_0().truncate().child(path))
            .children(lossy)
            .children(self.saver(sheet, cx))
            .children(line)
    }

    fn bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let bar = self.bar?;
        let input = if bar == Bar::Find { &self.query } else { &self.line };
        let close = dismiss("close-bar")
            .on_click(cx.listener(|this, _, window, cx| this.hide_bar(window, cx)));
        let row = div()
            .key_context("FileBar")
            .flex_none()
            .mx_3()
            .mb_2()
            .h(px(38.))
            .pl_3()
            .pr_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(COLOR_SURFACE_VOID)
            .child(glyph("search", 15., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().child(input.clone()));
        if bar == Bar::Line {
            return Some(row.child(close));
        }
        let (ix, on) = self.current();
        let empty = self.query.read(cx).text().is_empty() || self.finding.is_some();
        let count = match self.matches.len() {
            0 if empty => String::new(),
            0 => t!(viewer.none).into(),
            n if on => t!(viewer.match_of, ix = ix + 1, n = n),
            n => t!(viewer.matches, n = n),
        };
        let some = !self.matches.is_empty();
        let go = |id, icon, label, by| {
            icon_button(id, icon, label, Look::Ghost, some)
                .on_click(cx.listener(move |this, _, window, cx| this.step(by, window, cx)))
        };
        Some(
            row.child(muted().flex_none().text_size(SMALL).child(count))
                .child(go("previous", "chevron-up", t!(viewer.previous), -1))
                .child(go("next", "chevron", t!(viewer.next), 1))
                .child(close),
        )
    }

    fn content(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Div {
        let whole = div().flex_1().min_h_0().flex().flex_col();
        let anyway = matches!(sheet.trouble, Some(Trouble::Outside { .. })).then(|| {
            button("anyway", t!(viewer.anyway), Look::Soft, true).on_click(cx.listener(
                |this, _, window, cx| {
                    if let Some(sheet) = this.sheets.get_mut(this.active) {
                        sheet.reach = Reach::Anywhere;
                        let id = sheet.id;
                        window.focus(&this.focus, cx);
                        this.load(id, cx);
                    }
                },
            ))
        });
        match (&sheet.page, &sheet.trouble) {
            (Some(_), trouble) => {
                let trouble = trouble.as_ref().map(|trouble| {
                    warning(t!(viewer.stale, why = trouble)).mx_3().mb_2().children(anyway)
                });
                whole
                    .children(trouble)
                    .children(self.doubts(sheet, cx))
                    .child(div().flex_1().min_h_0().pb_2().child(self.body(cx)))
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
        let view = div()
            .key_context("FileView")
            .size_full()
            .flex()
            .flex_col()
            .on_action(
                cx.listener(|this, _: &Find, window, cx| this.show_bar(Bar::Find, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.show_bar(Bar::Line, window, cx)),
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
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.asking.take().is_some() {
                    return cx.notify();
                }
                match this.bar {
                    Some(_) => this.hide_bar(window, cx),
                    None => cx.propagate(),
                }
            }));
        let beside = self.model.read(cx).file_beside().is_some();
        let some = beside || !self.sheets.is_empty();
        let view = view.when(some, |view| view.child(self.tabs(cx)));
        let Some(sheet) = self.sheet() else {
            let choose = placeholder(t!(viewer.choose));
            return view.child(div().flex_1().min_h_0().child(choose));
        };
        view.child(self.place(sheet, cx)).children(self.bar(cx)).child(self.content(sheet, cx))
    }
}

impl FileView {
    fn passage(&self) -> Option<(&Page, Range<usize>)> {
        let sheet = self.sheet()?;
        let page = sheet.editable()?;
        let selected = sheet.selected();
        let end = page.line(page.line_of(selected.end)).end.max(selected.end);
        Some((page, page.start_of(page.line_of(selected.start))..end))
    }

    fn utf8(&self, range: &Range<usize>) -> Range<usize> {
        let Some((page, passage)) = self.passage() else { return 0..0 };
        let text = &page.text[passage.clone()];
        let offset = |target: usize| {
            let mut units = 0;
            let found = text.char_indices().find(|(_, c)| {
                let here = units >= target;
                units += c.len_utf16();
                here
            });
            passage.start + found.map_or(text.len(), |(at, _)| at)
        };
        offset(range.start)..offset(range.end)
    }

    fn utf16(&self, range: &Range<usize>) -> Range<usize> {
        let Some((page, passage)) = self.passage() else { return 0..0 };
        let offset = |at: usize| {
            let at = at.clamp(passage.start, passage.end);
            page.text[passage.start..at].encode_utf16().count()
        };
        offset(range.start)..offset(range.end)
    }

    fn target(&self, range: Option<Range<usize>>) -> Option<Range<usize>> {
        let selected = self.sheet()?.selected();
        Some(range.map(|range| self.utf8(&range)).or(self.marked.clone()).unwrap_or(selected))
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
        let range = self.utf8(&range);
        actual.replace(self.utf16(&range));
        Some(self.passage()?.0.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let sheet = self.sheet().filter(|sheet| sheet.editable().is_some())?;
        let reversed = sheet.head < sheet.anchor;
        Some(UTF16Selection { range: self.utf16(&sheet.selected()), reversed })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.utf8(&range);
        if let Some(sheet) = self.sheets.get_mut(self.active) {
            sheet.select(range, Show::Near);
            cx.notify();
        }
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let (page, passage) = self.passage()?;
        Some(page.text[passage].encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = self.target(range) {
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
        let Some(range) = self.target(range) else { return };
        let start = range.start;
        self.edit(cx, |sheet| {
            sheet.write(range.clone(), text, true).then_some((range, text.len()))
        });
        let whole = start..start + text.len();
        let fits = self.sheet().is_some_and(|sheet| sheet.head == whole.end);
        self.marked = (fits && !text.is_empty()).then_some(whole);
        if let Some(selected) = selected.filter(|_| self.marked.is_some())
            && let Some(sheet) = self.sheets.get_mut(self.active)
        {
            let at = |units: usize| {
                let mut seen = 0;
                let past = |c: &char| {
                    seen += c.len_utf16();
                    seen <= units
                };
                start + text.chars().take_while(past).map(char::len_utf8).sum::<usize>()
            };
            sheet.select(at(selected.start)..at(selected.end), Show::Near);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = self.utf8(&range).start;
        let sheet = self.sheet()?;
        let (page, rows) = sheet.page.as_ref()?;
        let row = rows.row_of(at);
        let range = page.row(rows, row);
        let line = shape(reveal(&page.text[range.clone()]), COLOR_TEXT_PRIMARY, window);
        let x = gutter(page, window) + line.x_for_index(page.shown_at(&range, at));
        let y = px(((row as f64 - sheet.top) * ROW.to_f64()) as f32);
        Some(Bounds::new(self.bounds.origin + point(x, y), size(px(1.), ROW)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.hit(point, window)?;
        Some(self.utf16(&(at..at)).start)
    }
}

fn char_width(window: &Window) -> Pixels {
    let font = window.text_system().resolve_font(&font(mono()));
    window.text_system().ch_advance(font, TEXT).unwrap_or(px(8.))
}

fn gutter(page: &Page, window: &Window) -> Pixels {
    gutter_width(page.digits(), window)
}

fn gutter_width(digits: usize, window: &Window) -> Pixels {
    PAD + char_width(window) * (digits + GAP) as f32
}

fn shape(text: String, color: Rgba, window: &Window) -> ShapedLine {
    let runs = vec![run(text.len(), color)];
    shape_runs((text, runs), window)
}

fn shape_runs((text, runs): (String, Vec<TextRun>), window: &Window) -> ShapedLine {
    window.text_system().shape_line(SharedString::from(text), TEXT, &runs, None)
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
