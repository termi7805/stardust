use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    ScrollStrategy, Stateful, StyledText, Task, UniformListScrollHandle, Window, actions, div,
    prelude::*, uniform_list,
};
use stardust_texts::t;

use super::{NAME_CHARS, PAGE, PageDown, PageUp, agent_in, line, name};
use crate::{
    editors,
    files::Root,
    replace::{Change, Order, Outcome, Progress, Rewrite, Why, undo as undo_all},
    scale::{Part, keep},
    search::{Ask, Batch, Hit, Matches, Search, Wrong, excerpt, literal},
    text::{clean, count},
    theme::*,
    ui::{
        Confirm, Dismiss, OpenInEditor, ReplaceText, SelectDown, SelectUp,
        desk::{self, Desk},
        editor,
        file_view::OpenFile,
        input::{Changed, SelectAll, TextInput},
        shortcuts::shortcut,
        widgets::*,
    },
};

const PAUSE: Duration = Duration::from_millis(200);
const NEAR: usize = 16;
const FAR: usize = 30;
const SHOWN: usize = 120;
const BEFORE: usize = 80;
const WIDE: usize = 300;
const FOLDER: usize = 24;
const WAITING: usize = 4;
const HELD: Duration = Duration::from_millis(500);
const ARROW: f32 = 20.;
const TOLD: usize = 200;
const LOOK_EVERY: Duration = Duration::from_millis(150);

actions!(contents, [MatchCase, WholeWord, UseExpression, ReplacePicked, LeaveOut]);

pub struct Replaced;

impl EventEmitter<Replaced> for Contents {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    File(usize),
    Line(usize, usize),
    New(usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Line(usize, usize),
    File(usize),
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tally {
    times: usize,
    files: usize,
    stuck: usize,
}

struct Work {
    progress: Arc<Progress>,
    total: usize,
    undoing: bool,
}

struct Report {
    text: String,
    skipped: Vec<(PathBuf, Why)>,
    left: usize,
    undo: Option<(Root, Vec<Change>)>,
}

#[derive(Default)]
struct Results {
    files: Vec<Matches>,
    folded: HashSet<usize>,
    out: HashMap<PathBuf, HashSet<usize>>,
    both: bool,
    rows: Vec<Row>,
    picked: Option<usize>,
    lines: usize,
    unread: usize,
    cut: bool,
}

#[derive(Clone, PartialEq)]
enum State {
    Quiet,
    Searching,
    Paused,
    Done,
    Wrong(Wrong),
}

pub struct Contents {
    root: Option<Root>,
    focus: FocusHandle,
    query: Entity<TextInput>,
    only: Entity<TextInput>,
    with: Entity<TextInput>,
    desk: Desk,
    replacing: bool,
    search: Option<Arc<Search>>,
    rewrite: Option<Result<Rewrite, String>>,
    tally: Tally,
    asking: Option<FocusHandle>,
    work: Option<Work>,
    report: Option<Report>,
    turn: usize,
    pressed: Option<Instant>,
    case: bool,
    word: bool,
    expression: bool,
    results: Results,
    old: bool,
    state: State,
    running: Option<Task<()>>,
    scroll: UniformListScrollHandle,
}

impl Results {
    fn add(&mut self, batch: Batch) {
        for file in batch.files {
            let ix = self.files.len();
            self.lines += file.hits.len();
            self.rows.extend(rows_of(ix, file.hits.len(), self.both));
            self.files.push(file);
        }
        self.unread += batch.unread;
        self.cut |= batch.cut;
        if self.picked.is_none() && !self.rows.is_empty() {
            self.picked = Some(1);
        }
    }

    fn fold(&mut self, file: usize) {
        if !self.folded.remove(&file) {
            self.folded.insert(file);
        }
        self.lay();
        self.picked = self.rows.iter().position(|row| *row == Row::File(file));
    }

    fn lay(&mut self) {
        let shown = self.files.iter().enumerate().filter(|(_, matches)| !matches.hits.is_empty());
        let rows = shown.flat_map(|(ix, matches)| {
            let hits = if self.folded.contains(&ix) { 0 } else { matches.hits.len() };
            rows_of(ix, hits, self.both)
        });
        self.rows = rows.collect();
    }

    fn show_both(&mut self, both: bool) {
        if self.both != both {
            self.both = both;
            let picked = self.picked.and_then(|ix| self.rows.get(ix).copied());
            self.lay();
            self.picked = picked.and_then(|picked| self.rows.iter().position(|row| *row == picked));
        }
    }

    fn next(&self) -> Self {
        Self { out: self.out.clone(), both: self.both, ..Self::default() }
    }

    fn is_out(&self, file: usize, hit: usize) -> bool {
        let matches = &self.files[file];
        self.out.get(&matches.path).is_some_and(|out| out.contains(&matches.hits[hit].line))
    }

    fn is_file_out(&self, file: usize) -> bool {
        (0..self.files[file].hits.len()).all(|hit| self.is_out(file, hit))
    }

    fn leave_out(&mut self, row: Row) {
        let (file, hits) = match row {
            Row::File(file) => (file, 0..self.files[file].hits.len()),
            Row::Line(file, hit) | Row::New(file, hit) => (file, hit..hit + 1),
        };
        let out = !hits.clone().all(|hit| self.is_out(file, hit));
        let Matches { path, hits: all, .. } = &self.files[file];
        let lines = self.out.entry(path.clone()).or_default();
        for hit in &all[hits] {
            if out {
                lines.insert(hit.line)
            } else {
                lines.remove(&hit.line)
            };
        }
    }

    fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for (file, matches) in self.files.iter().enumerate() {
            let mut times = 0;
            for (ix, hit) in matches.hits.iter().enumerate() {
                match hit.whole {
                    None => tally.stuck += 1,
                    Some(_) if self.is_out(file, ix) => {}
                    Some(_) => times += hit.times,
                }
            }
            tally.times += times;
            tally.files += usize::from(times > 0);
        }
        tally
    }

    fn orders(&self, which: Which) -> Vec<Order> {
        let files = match which {
            Which::All => 0..self.files.len(),
            Which::File(file) | Which::Line(file, _) => file..file + 1,
        };
        let order = |file: usize| {
            let matches = &self.files[file];
            let wanted = |ix: usize| match which {
                Which::Line(_, only) => only == ix,
                _ => true,
            };
            let hits =
                matches.hits.iter().enumerate().filter(|(ix, hit)| {
                    hit.whole.is_some() && wanted(*ix) && !self.is_out(file, *ix)
                });
            let lines: Vec<_> = hits.map(|(_, hit)| hit.line).collect();
            let order = Order { path: matches.path.clone(), digest: matches.digest, lines };
            (!order.lines.is_empty()).then_some(order)
        };
        files.filter_map(order).collect()
    }

    fn replaced(&mut self, orders: &[Order], changes: &[Change]) {
        let changes: HashMap<_, _> = changes.iter().map(|change| (&change.path, change)).collect();
        let orders: HashMap<_, _> = orders.iter().map(|order| (&order.path, order)).collect();
        for matches in &mut self.files {
            let Some(change) = changes.get(&matches.path) else { continue };
            let lines = &orders[&matches.path].lines;
            matches.digest = change.digest;
            matches.hits.retain(|hit| lines.binary_search(&hit.line).is_err());
        }
        self.lines = self.files.iter().map(|matches| matches.hits.len()).sum();
        let picked = self.picked.unwrap_or(0);
        self.lay();
        let near = picked.min(self.rows.len().saturating_sub(1));
        let line = |ix: &usize| matches!(self.rows[*ix], Row::Line(..));
        let after = (near..self.rows.len()).find(line);
        self.picked = after.or_else(|| (0..near).rev().find(line));
    }

    fn step(&mut self, by: isize) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let mut to = self.picked?.saturating_add_signed(by).min(last);
        if matches!(self.rows[to], Row::New(..)) {
            to = if by > 0 && to < last { to + 1 } else { to - 1 };
        }
        self.picked = Some(to);
        self.picked
    }
}

fn rows_of(file: usize, hits: usize, both: bool) -> impl Iterator<Item = Row> {
    let of = move |hit| {
        [Some(Row::Line(file, hit)), both.then_some(Row::New(file, hit))].into_iter().flatten()
    };
    [Row::File(file)].into_iter().chain((0..hits).flat_map(of))
}

impl Contents {
    pub fn new(desk: Desk, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(contents.search), 1, cx).bare());
        let only = cx.new(|cx| TextInput::new(|| t!(contents.only), 1, cx).bare());
        let with = cx.new(|cx| TextInput::new(|| t!(contents.replace), 1, cx).bare());
        cx.subscribe(&with, |this, _, _: &Changed, cx| this.rewrite(cx)).detach();
        for input in [&query, &only] {
            cx.subscribe(input, |this, _, _: &Changed, cx| this.start(cx)).detach();
        }
        Self {
            root: None,
            focus: cx.focus_handle(),
            query,
            only,
            with,
            desk,
            replacing: false,
            search: None,
            rewrite: None,
            tally: Tally::default(),
            asking: None,
            work: None,
            report: None,
            turn: 0,
            pressed: None,
            case: false,
            word: false,
            expression: false,
            results: Results::default(),
            old: false,
            state: State::Quiet,
            running: None,
            scroll: keep(UniformListScrollHandle::new(), Part::Interface, cx),
        }
    }

    pub fn go(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(root) {
            self.root = Some(root.clone());
            self.results = Results::default();
            (self.search, self.rewrite, self.asking, self.report) = (None, None, None, None);
            self.turn += 1;
            (self.running, self.state) = (None, State::Paused);
            cx.notify();
        }
    }

    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.query.focus_handle(cx), cx);
        self.query.update(cx, |query, cx| query.select_all(&SelectAll, window, cx));
        let kept = self.replacing && self.state == State::Done && !self.results.out.is_empty();
        if !kept && self.work.is_none() {
            self.start(cx);
        }
    }

    pub fn show_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replacing = true;
        self.rewrite(cx);
        if !self.query.read(cx).text().is_empty() {
            window.focus(&self.with.focus_handle(cx), cx);
            self.with.update(cx, |with, cx| with.select_all(&SelectAll, window, cx));
        }
    }

    fn toggle_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.replacing {
            true => {
                self.replacing = false;
                self.rewrite(cx);
                window.focus(&self.query.focus_handle(cx), cx);
            }
            false => self.show_replace(window, cx),
        }
    }

    fn rewrite(&mut self, cx: &mut Context<Self>) {
        let with = self.with.read(cx).text();
        let new = |search: &Arc<Search>| Rewrite::new(search, with, self.expression);
        self.rewrite = self.search.as_ref().filter(|_| self.replacing).map(new);
        self.results.show_both(matches!(self.rewrite, Some(Ok(_))));
        self.asking = None;
        cx.notify();
    }

    pub fn within(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.only.update(cx, |only, cx| only.set_text(literal(folder), cx));
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub fn pause(&mut self) {
        if self.running.take().is_some() {
            self.state = State::Paused;
        }
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        if self.state == State::Paused {
            self.start(cx);
        }
    }

    fn ask(&self, cx: &App) -> Ask {
        Ask {
            text: self.query.read(cx).text().to_owned(),
            case: self.case,
            word: self.word,
            regex: self.expression,
            only: self.only.read(cx).text().to_owned(),
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.results.out.clear();
        self.look(cx);
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.asking = None;
        self.turn += 1;
        let ask = self.ask(cx);
        let Some(root) = self.root.clone().filter(|_| !ask.text.is_empty()) else {
            (self.results, self.running) = (self.results.next(), None);
            (self.search, self.rewrite) = (None, None);
            self.tally = Tally::default();
            self.state = State::Quiet;
            return;
        };
        (self.old, self.results.picked) = (true, None);
        self.state = State::Searching;
        self.running = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let search = cx.background_spawn(async move { Search::new(&ask) }).await;
            let search = match search {
                Ok(search) => Arc::new(search),
                Err(wrong) => {
                    let _ = this.update(cx, |this, cx| this.end(State::Wrong(wrong), cx));
                    return;
                }
            };
            let ours = search.clone();
            let _ = this.update(cx, |this, cx| {
                this.search = Some(ours);
                this.rewrite(cx);
            });
            let (out, found) = async_channel::bounded(WAITING);
            let _work = cx.background_spawn(async move { search.run(&root, &out) });
            while let Ok(batch) = found.recv().await {
                if this.update(cx, |this, cx| this.add(batch, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.end(State::Done, cx));
        }));
    }

    fn add(&mut self, batch: Batch, cx: &mut Context<Self>) {
        if self.old {
            (self.old, self.results) = (false, self.results.next());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.results.add(batch);
        cx.notify();
    }

    fn end(&mut self, state: State, cx: &mut Context<Self>) {
        if self.old {
            (self.old, self.results) = (false, self.results.next());
        }
        self.tally = self.results.tally();
        (self.state, self.running) = (state, None);
        cx.notify();
    }

    fn turn(&mut self, choose: fn(&mut Self) -> &mut bool, cx: &mut Context<Self>) {
        let on = choose(self);
        *on = !*on;
        self.start(cx);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(ix) = self.results.step(by) {
            let to = if ix == 1 { 0 } else { ix };
            self.scroll.scroll_to_item(to, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.results.picked {
            self.press(ix, window, cx);
        }
    }

    fn press(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.results.rows.get(ix).copied() else { return };
        cx.notify();
        match row {
            Row::File(file) => {
                self.results.fold(file);
                if let Some(ix) = self.results.picked {
                    self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
                }
            }
            Row::Line(file, hit) | Row::New(file, hit) => {
                self.results.picked =
                    self.results.rows.iter().position(|r| *r == Row::Line(file, hit));
                let Some(root) = self.root.clone() else { return };
                let matches = &self.results.files[file];
                let line = matches.hits[hit].line;
                let open = OpenFile { root, path: matches.path.clone(), lines: Some(line..=line) };
                window.dispatch_action(Box::new(open), cx);
            }
        }
    }

    fn edit_outside(&self, cx: &mut Context<Self>) {
        let (Some(row), Some(root)) = (self.picked(), self.root.clone()) else {
            return cx.propagate();
        };
        let (Row::File(file) | Row::Line(file, _) | Row::New(file, _)) = row;
        let matches = &self.results.files[file];
        let line = match row {
            Row::File(_) => None,
            Row::Line(_, hit) | Row::New(_, hit) => Some(matches.hits[hit].line),
        };
        let ask = editors::Ask::new(root, matches.path.clone(), line);
        editor::open(ask, &self.desk.model, cx);
    }

    fn can_replace(&self) -> bool {
        self.replacing
            && matches!(self.rewrite, Some(Ok(_)))
            && self.state == State::Done
            && !self.old
            && self.work.is_none()
    }

    fn leave_out(&mut self, row: Row, cx: &mut Context<Self>) {
        if self.replacing && self.work.is_none() {
            self.results.leave_out(row);
            self.tally = self.results.tally();
            self.asking = None;
            cx.notify();
        }
    }

    fn picked(&self) -> Option<Row> {
        self.results.rows.get(self.results.picked?).copied()
    }

    fn replace_picked(&mut self, cx: &mut Context<Self>) {
        let held = self.pressed.replace(Instant::now()).is_some_and(|last| last.elapsed() < HELD);
        if held {
            return;
        }
        match self.picked() {
            Some(Row::File(file)) => self.replace(Which::File(file), cx),
            Some(Row::Line(file, hit) | Row::New(file, hit)) => {
                self.replace(Which::Line(file, hit), cx)
            }
            None => {}
        }
    }

    fn ask_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_replace() && !self.results.cut {
            let no = cx.focus_handle().tab_stop(true);
            window.focus(&no, cx);
            self.asking = Some(no);
            cx.notify();
        }
    }

    fn unask(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let asked = self.asking.take().is_some();
        if asked {
            window.focus(&self.with.focus_handle(cx), cx);
            cx.notify();
        }
        asked
    }

    fn replace(&mut self, which: Which, cx: &mut Context<Self>) {
        let whole = match which {
            Which::All => !self.results.cut,
            Which::File(file) => !self.results.files[file].cut,
            Which::Line(..) => true,
        };
        let Some(Ok(rewrite)) = self.rewrite.clone() else { return };
        let Some(root) = self.root.clone().filter(|_| whole && self.can_replace()) else { return };
        let (orders, open) = apart(&root, self.results.orders(which), |order| &order.path, cx);
        if orders.is_empty() && open.is_empty() {
            return;
        }
        let paths = orders.iter().map(|order| &order.path);
        let files = paths.map(|path| root.join(path)).collect();
        let place = root.clone();
        let run = move |progress: &Arc<Progress>| {
            let outcome = rewrite.run(&place, &orders, progress);
            (orders, outcome)
        };
        let turn = self.turn;
        self.work(false, files, run, cx, move |this, (orders, mut outcome), _| {
            outcome.skipped.extend(open);
            if this.turn == turn {
                this.results.replaced(&orders, &outcome.done);
                this.tally = this.results.tally();
            }
            let Outcome { done, skipped, left } = outcome;
            let times: usize = done.iter().map(|change| change.times).sum();
            let text = match done.is_empty() {
                true => t!(contents.nothing).into(),
                false => t!(contents.replaced, n = times, files = files_text(done.len())),
            };
            let undo = (!done.is_empty()).then_some((root, done));
            this.report = Some(Report { text, skipped, left, undo });
        });
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let undo = self.report.as_mut().and_then(|report| report.undo.take());
        let Some((root, all)) = undo else { return };
        let (changes, open) = apart(&root, all.clone(), |change| &change.path, cx);
        let files = changes.iter().map(|change| root.join(&change.path)).collect();
        let place = root.clone();
        let run = move |progress: &Arc<Progress>| undo_all(&place, &changes, progress);
        self.work(true, files, run, cx, move |this, mut outcome, cx| {
            outcome.skipped.extend(open);
            let left = still(all, &outcome);
            let Outcome { done, skipped, left: untouched } = outcome;
            let text = t!(contents.undone, files = files_text(done.len()));
            let here = this.root.as_ref() == Some(&root);
            let undo = (!left.is_empty()).then_some((root, left));
            this.report = Some(Report { text, skipped, left: untouched, undo });
            if here {
                this.look(cx);
            }
        });
    }

    fn work<T: Send + 'static>(
        &mut self,
        undoing: bool,
        files: HashSet<PathBuf>,
        run: impl FnOnce(&Arc<Progress>) -> T + Send + 'static,
        cx: &mut Context<Self>,
        end: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let views: Vec<_> = desk::views(cx).cloned().collect();
        for view in views {
            view.update(cx, |view, cx| view.hold_all(&files, cx));
        }
        let progress = Arc::new(Progress::default());
        let ours = progress.clone();
        self.asking = None;
        self.report = self.report.take().filter(|_| undoing);
        self.work = Some(Work { progress, total: files.len(), undoing });
        let done = cx.background_spawn(async move { run(&ours) });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            cx.update(|cx| {
                desk::on_each(cx, |view, _, cx| view.release_all(&files, cx));
                let _ = this.update(cx, |this, cx| {
                    this.work = None;
                    end(this, done, cx);
                    cx.emit(Replaced);
                    cx.notify();
                });
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK_EVERY).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.work.is_some()
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub fn write(&mut self, text: &str, with: &str, cx: &mut Context<Self>) {
        self.replacing = true;
        self.query.update(cx, |query, cx| query.set_text(text.to_owned(), cx));
        self.with.update(cx, |input, cx| input.set_text(with.to_owned(), cx));
    }

    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        self.can_replace()
    }

    #[cfg(test)]
    pub fn replace_all(&mut self, cx: &mut Context<Self>) {
        self.replace(Which::All, cx);
    }

    #[cfg(test)]
    pub fn undo_last(&mut self, cx: &mut Context<Self>) {
        self.undo(cx);
    }

    #[cfg(test)]
    pub fn skipped(&self) -> Option<Vec<(PathBuf, Why)>> {
        Some(self.report.as_ref().filter(|_| self.work.is_none())?.skipped.clone())
    }

    fn field(&self, icon: &'static str, input: &Entity<TextInput>) -> Div {
        div()
            .flex_none()
            .mx_3()
            .mb_2()
            .h(px(34.))
            .pl_2p5()
            .pr_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(COLOR_SURFACE_VOID)
            .child(glyph(icon, 14., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().child(input.clone()))
    }

    fn arrow(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let keys = shortcut(&ReplaceText, cx);
        let about = gpui::SharedString::from(t!(contents.show_replace, keys = keys));
        let chevron = if self.replacing { "chevron" } else { "chevron-right" };
        button("arrow", "", Look::Ghost, true)
            .w(px(ARROW))
            .h(px(28.))
            .px_0()
            .rounded(px(RADIUS_BADGE))
            .child(glyph(chevron, 12., COLOR_TEXT_MUTED))
            .aria_label(about.clone())
            .aria_expanded(self.replacing)
            .tooltip(move |_, cx| tip_view(about.clone(), cx))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_replace(window, cx)))
    }

    fn choices(&self, cx: &mut Context<Self>) -> Div {
        let choice = |id, label: &'static str, about: String, on: bool, choose| {
            let about = gpui::SharedString::from(about);
            tab(id, label, on)
                .h(px(24.))
                .w(px(26.))
                .px_0()
                .text_size(SMALL)
                .rounded(px(RADIUS_BADGE))
                .when(on, |b| b.text_color(COLOR_ACCENT_CERENKOV))
                .aria_label(about.clone())
                .aria_selected(on)
                .tooltip(move |_, cx| tip_view(about.clone(), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.turn(choose, cx)))
        };
        let with = |text: &str, keys| format!("{text} ({keys})");
        let case = with(t!(contents.case), shortcut(&MatchCase, cx));
        let word = with(t!(contents.word), shortcut(&WholeWord, cx));
        let expression = with(t!(contents.expression), shortcut(&UseExpression, cx));
        div()
            .flex_none()
            .flex()
            .gap_0p5()
            .child(choice("case", "Aa", case, self.case, |this| &mut this.case))
            .child(choice("word", "ab", word, self.word, |this| &mut this.word).underline())
            .child(choice("expression", ".*", expression, self.expression, |this| {
                &mut this.expression
            }))
    }

    fn told(&self) -> Div {
        let results = &self.results;
        let small = |text: String, color| div().text_size(SMALL).text_color(color).child(text);
        let found = match &self.state {
            State::Searching if self.old || results.rows.is_empty() => {
                Some(small(t!(explorer.searching).into(), COLOR_TEXT_MUTED))
            }
            State::Wrong(wrong) => Some(small(
                match wrong {
                    Wrong::Pattern(reason) => t!(contents.bad_expression, reason = reason),
                    Wrong::Filter(reason) => t!(contents.bad_filter, reason = reason),
                },
                COLOR_SEMANTIC_FAULT,
            )),
            State::Quiet | State::Paused => None,
            _ if results.rows.is_empty() => None,
            state => {
                let lines = t!(contents.lines, n = results.lines);
                let files = results.files.iter().filter(|file| !file.hits.is_empty()).count();
                let files = files_text(files);
                let more = if *state == State::Searching { "…" } else { "" };
                Some(small(
                    t!(contents.found, lines = lines, files = files) + more,
                    COLOR_TEXT_MUTED,
                ))
            }
        };
        let cut = results.cut.then(|| small(t!(contents.cut).into(), COLOR_SEMANTIC_CHECKPOINT));
        let stuck = Some(self.tally.stuck).filter(|n| *n > 0 && self.replacing);
        let stuck = stuck.map(|n| small(t!(contents.stuck, n = n), COLOR_SYNTAX_COMMENT));
        let group = match &self.rewrite {
            Some(Err(group)) => {
                let group = clean(group, NAME_CHARS);
                Some(small(t!(contents.no_group, name = group), COLOR_SEMANTIC_FAULT))
            }
            _ => None,
        };
        let unread = Some(results.unread).filter(|n| *n > 0);
        let unread = unread.map(|n| small(t!(contents.unread, n = n), COLOR_SYNTAX_COMMENT));
        div()
            .flex_none()
            .px_4()
            .pb_2()
            .flex()
            .flex_col()
            .gap_1()
            .children(found)
            .children(cut)
            .children(unread)
            .children(stuck)
            .children(group)
    }

    fn all(&self, cx: &mut Context<Self>) -> Option<Div> {
        let place = || div().flex_none().mx_3().mb_2().flex().flex_col().gap_2().text_size(SMALL);
        if let Some(Work { progress, total, undoing }) = &self.work {
            let done = progress.done.load(Ordering::Relaxed);
            let text = match undoing {
                true => t!(contents.undoing, done = done, total = total),
                false => t!(contents.replacing, done = done, total = total),
            };
            let progress = progress.clone();
            let stop = button("stop", t!(contents.stop), Look::Soft, true)
                .h(px(24.))
                .text_size(SMALL)
                .on_click(move |_, _, _| progress.stop.store(true, Ordering::Relaxed));
            let text = muted().flex_1().min_w_0().child(text);
            return Some(
                place().child(div().flex().items_center().gap_2().child(text).child(stop)),
            );
        }
        if !self.replacing || self.results.rows.is_empty() || self.tally.times == 0 {
            return None;
        }
        let Tally { times, files, .. } = self.tally;
        let files = files_text(files);
        let Some(no) = &self.asking else {
            let ready = self.can_replace() && !self.results.cut;
            let label = t!(contents.replace_all, n = times, files = files);
            let all = button("all", label, Look::Soft, ready)
                .w_full()
                .when(ready, |b| b.on_click(cx.listener(|this, _, w, cx| this.ask_all(w, cx))));
            let cut = self.results.cut.then(|| muted().child(t!(contents.cut_all)));
            return Some(place().child(all).children(cut));
        };
        let busy = self.root.as_ref().is_some_and(|r| agent_in(self.desk.model.read(cx), r));
        let busy = busy.then(|| {
            let sign = glyph("alert", 15., COLOR_SEMANTIC_CHECKPOINT);
            let text = div().flex_1().min_w_0().child(t!(explorer.agent_here));
            muted().flex().items_center().gap_2().child(sign).child(text)
        });
        let cancel = button("no", t!(common.cancel), Look::Ghost, true).track_focus(no).on_click(
            cx.listener(|this, _, window, cx| {
                this.unask(window, cx);
            }),
        );
        let go =
            button("yes", t!(contents.replace_it), Look::Solid(COLOR_SEMANTIC_CHECKPOINT), true)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.unask(window, cx);
                    this.replace(Which::All, cx);
                }));
        Some(
            place()
                .p_3()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(fade(COLOR_SEMANTIC_CHECKPOINT, 0.1))
                .child(div().child(t!(contents.ask_all, n = times, files = files)))
                .children(busy)
                .child(div().flex().justify_end().gap_2().child(cancel).child(go)),
        )
    }

    fn reported(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Report { text, skipped, left, undo } = self
            .report
            .as_ref()
            .filter(|_| self.replacing && self.work.is_none() && self.asking.is_none())?;
        let close = dismiss("close-report").on_click(cx.listener(|this, _, _, cx| {
            this.report = None;
            cx.notify();
        }));
        let undo = undo.is_some().then(|| {
            button("undo", t!(contents.undo), Look::Soft, true)
                .h(px(24.))
                .px_2()
                .text_size(SMALL)
                .on_click(cx.listener(|this, _, _, cx| this.undo(cx)))
        });
        let left = (*left > 0).then(|| muted().child(t!(contents.left, files = files_text(*left))));
        let why = (!skipped.is_empty()).then(|| {
            let told = |(path, why): &(PathBuf, Why)| {
                let path = clean(&path.to_string_lossy(), 2 * NAME_CHARS);
                let why = clean(&why.to_string(), 2 * NAME_CHARS);
                div().child(div().child(path)).child(muted().child(why))
            };
            let more = skipped.len().saturating_sub(TOLD);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_color(COLOR_SEMANTIC_CHECKPOINT)
                        .child(t!(contents.skipped, files = files_text(skipped.len()))),
                )
                .child(
                    div()
                        .id("skipped")
                        .max_h(px(96.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(skipped.iter().take(TOLD).map(told))
                        .children((more > 0).then(|| muted().child(t!(contents.more, n = more)))),
                )
        });
        Some(
            div()
                .flex_none()
                .mx_3()
                .mb_2()
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(veil(0.05))
                .text_size(SMALL)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(text.clone()))
                        .children(undo)
                        .child(close),
                )
                .children(left)
                .children(why),
        )
    }

    fn tools(&self, ix: usize, row: Row, picked: bool, cx: &mut Context<Self>) -> Option<Div> {
        let (which, out, ready, label) = match row {
            Row::File(file) => {
                let some = self.results.files[file].hits.iter().any(|hit| hit.whole.is_some());
                let whole = some && !self.results.files[file].cut;
                (
                    Which::File(file),
                    self.results.is_file_out(file),
                    whole,
                    t!(contents.replace_file),
                )
            }
            Row::Line(file, hit) => {
                let whole = self.results.files[file].hits[hit].whole.is_some();
                let label = t!(contents.replace_line);
                (Which::Line(file, hit), self.results.is_out(file, hit), whole, label)
            }
            Row::New(..) => return None,
        };
        if !self.can_replace() {
            return None;
        }
        let tool = |id, icon, label: &'static str| {
            icon_button((id, ix), icon, label, Look::Ghost, true)
                .size(px(20.))
                .tooltip(move |_, cx| tip_view(label.into(), cx))
        };
        let (icon, about) = match out {
            true => ("plus", t!(contents.take_in)),
            false => ("close", t!(contents.leave_out)),
        };
        let leave =
            tool("out", icon, about).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.leave_out(row, cx);
            }));
        let replace = (ready && !out).then(|| {
            tool("replace", "replace", label).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.replace(which, cx);
                },
            ))
        });
        let tools = div()
            .absolute()
            .right_1()
            .flex()
            .rounded(px(RADIUS_BADGE))
            .bg(COLOR_SURFACE_ELEVATED)
            .children(replace)
            .child(leave);
        let shown = picked || out;
        Some(tools.when(!shown, |d| d.invisible().group_hover("file", |s| s.visible())))
    }

    fn row(&self, ix: usize, tight: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let picked = self.results.picked == Some(ix);
        let row = line(ix, picked, true)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.press(ix, window, cx)));
        let tools = self.tools(ix, self.results.rows[ix], picked, cx);
        let covered = tools.is_some()
            && (picked
                || matches!(self.results.rows[ix], Row::File(f) if self.results.is_file_out(f)));
        match self.results.rows[ix] {
            Row::File(file) => {
                let matches = &self.results.files[file];
                let folded = self.results.folded.contains(&file);
                let chevron = if folded { "chevron-right" } else { "chevron" };
                let folder = matches.path.parent().unwrap_or(Path::new("")).to_string_lossy();
                let more = if matches.cut { "+" } else { "" };
                let whole = gpui::SharedString::from(clean(
                    &matches.path.to_string_lossy(),
                    2 * NAME_CHARS,
                ));
                row.pl_1()
                    .when(self.replacing && self.results.is_file_out(file), |d| d.opacity(0.5))
                    .tooltip(move |_, cx| tip_view(whole.clone(), cx))
                    .child(glyph(chevron, 12., COLOR_TEXT_MUTED))
                    .child(file_glyph(&matches.path, 16.))
                    .child(div().flex_none().max_w(px(150.)).truncate().child(name(&matches.path)))
                    .child(
                        muted()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(SMALL)
                            .child(tail(&folder, FOLDER)),
                    )
                    .child(
                        muted()
                            .when(covered, |d| d.invisible())
                            .flex_none()
                            .text_size(SMALL)
                            .child(count(matches.hits.len() as u64) + more),
                    )
                    .children(tools)
            }
            shown @ (Row::Line(file, hit) | Row::New(file, hit)) => {
                let Hit { line, text, marks, whole, .. } = &self.results.files[file].hits[hit];
                let new = matches!(shown, Row::New(..));
                let rewrite = self.rewrite.as_ref().and_then(|rewrite| rewrite.as_ref().ok());
                let (text, marks) = match (whole, rewrite) {
                    (Some(whole), Some(rewrite)) if new => {
                        let (text, marks, _) = rewrite.line(whole);
                        excerpt(&text, &marks, BEFORE, WIDE)
                    }
                    _ if new => (String::from("—"), vec![]),
                    _ => (text.clone(), marks.clone()),
                };
                let whole = gpui::SharedString::from(text.clone());
                let near = |chars: usize| (chars as f32 * tight) as usize;
                let far = marks
                    .first()
                    .is_some_and(|mark| text[..mark.start].chars().count() > near(FAR));
                let (text, marks) =
                    excerpt(&text, &marks, near(if far { NEAR } else { FAR }), SHOWN);
                let color = match (self.results.both, new) {
                    (false, _) => COLOR_SEMANTIC_CHECKPOINT,
                    (true, false) => COLOR_SEMANTIC_FAULT,
                    (true, true) => COLOR_SEMANTIC_VERIFIED,
                };
                let number = if new { "→".to_owned() } else { line.to_string() };
                let out = self.replacing && self.results.is_out(file, hit);
                let look = HighlightStyle {
                    color: Some(COLOR_TEXT_PRIMARY.into()),
                    background_color: Some(fade(color, 0.28).into()),
                    ..HighlightStyle::default()
                };
                let marks: Vec<_> = marks.into_iter().map(|mark| (mark, look)).collect();
                row.pl_2()
                    .gap_2()
                    .when(out, |d| d.opacity(0.5))
                    .tooltip(move |_, cx| tip_view(whole.clone(), cx))
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(32.))
                            .text_right()
                            .text_color(COLOR_SYNTAX_COMMENT)
                            .child(number),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(COLOR_TEXT_MUTED)
                            .child(StyledText::new(text).with_highlights(marks)),
                    )
                    .children(tools)
            }
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        let whole = div().flex_1().min_h_0().px_2().pb_2();
        if self.results.rows.is_empty() {
            let text = match self.state {
                State::Done if self.replacing && self.report.is_some() => return whole,
                State::Done => t!(contents.none),
                State::Quiet => t!(contents.hint),
                _ => return whole,
            };
            return whole.child(placeholder(text));
        }
        let rows = cx.processor(|this, range: Range<usize>, window, cx| {
            let tight = super::tight(this.desk.room(window));
            range.map(|ix| this.row(ix, tight, cx)).collect()
        });
        let list = uniform_list("found", self.results.rows.len(), rows);
        let list = list.track_scroll(&self.scroll).size_full();
        whole.when(self.old, |d| d.opacity(0.5)).child(list)
    }
}

fn files_text(n: usize) -> String {
    t!(contents.files, n = n)
}

fn apart<T>(
    root: &Root,
    all: Vec<T>,
    path: impl Fn(&T) -> &PathBuf,
    cx: &App,
) -> (Vec<T>, Vec<(PathBuf, Why)>) {
    let busy = |one: &T| {
        let whole = root.join(path(one));
        desk::views(cx).any(|files| files.read(cx).is_open_and_busy(&whole))
    };
    let (open, free): (Vec<_>, Vec<_>) = all.into_iter().partition(busy);
    (free, open.iter().map(|one| (path(one).clone(), Why::Open)).collect())
}

fn still(all: Vec<Change>, outcome: &Outcome) -> Vec<Change> {
    let done = outcome.done.iter().map(|change| &change.path);
    let changed = outcome.skipped.iter().filter(|(_, why)| *why == Why::Changed);
    let over: HashSet<_> = done.chain(changed.map(|(path, _)| path)).collect();
    all.into_iter().filter(|change| !over.contains(&change.path)).collect()
}

fn tail(folder: &str, most: usize) -> String {
    let folder = clean(folder, 2 * NAME_CHARS);
    match folder.char_indices().rev().nth(most) {
        Some((at, _)) => format!("…{}", &folder[at..]),
        None => folder,
    }
}

impl Focusable for Contents {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl Render for Contents {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &MatchCase, _, cx| this.turn(|t| &mut t.case, cx)))
            .on_action(cx.listener(|this, _: &WholeWord, _, cx| this.turn(|t| &mut t.word, cx)))
            .on_action(
                cx.listener(|this, _: &UseExpression, _, cx| this.turn(|t| &mut t.expression, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| this.edit_outside(cx)))
            .on_action(cx.listener(|this, _: &ReplacePicked, _, cx| this.replace_picked(cx)))
            .on_action(cx.listener(|this, _: &LeaveOut, _, cx| {
                if let Some(row) = this.picked() {
                    this.leave_out(row, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if !this.unask(window, cx) {
                    cx.propagate();
                }
            }))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                self.field("search", &self.query)
                    .relative()
                    .ml(px(12. + ARROW))
                    .child(self.choices(cx))
                    .child(div().absolute().left(px(-ARROW - 2.)).child(self.arrow(cx))),
            )
            .children(self.replacing.then(|| self.field("replace", &self.with).ml(px(12. + ARROW))))
            .child(self.field("folder", &self.only))
            .child(self.told())
            .children(self.all(cx))
            .children(self.reported(cx))
            .child(self.body(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(files: &[(&str, usize)]) -> Batch {
        let hit = |ix| Hit {
            line: ix + 1,
            text: "uno".into(),
            marks: vec![],
            times: 2,
            whole: Some("uno uno".into()),
        };
        let matches = |(path, n): &(&str, usize)| Matches {
            path: (*path).into(),
            digest: 1,
            hits: (0..*n).map(hit).collect(),
            cut: false,
        };
        Batch { files: files.iter().map(matches).collect(), ..Batch::default() }
    }

    #[test]
    fn a_deep_folder_is_told_by_its_end() {
        assert_eq!(tail("app/src", 7), "app/src");
        assert_eq!(tail("app/añ/ui", 4), "…añ/ui");
    }

    #[test]
    fn results_grow_without_moving_and_files_fold() {
        let mut results = Results::default();
        assert_eq!(results.step(1), None);
        results.add(batch(&[]));
        assert_eq!(results.picked, None);
        results.add(batch(&[("a", 2)]));
        assert_eq!((results.picked, results.rows.len()), (Some(1), 3));
        assert_eq!(results.step(1), Some(2));
        results.add(batch(&[("b", 1)]));
        assert_eq!((results.picked, results.lines), (Some(2), 3));
        assert_eq!(results.rows[3..], [Row::File(1), Row::Line(1, 0)]);
        assert_eq!((results.step(9), results.step(-9)), (Some(4), Some(0)));

        results.fold(0);
        assert_eq!(results.rows, [Row::File(0), Row::File(1), Row::Line(1, 0)]);
        results.fold(1);
        assert_eq!((results.rows.len(), results.picked), (2, Some(1)));
        results.fold(0);
        assert_eq!((results.rows.len(), results.picked), (4, Some(0)));
    }

    #[test]
    fn what_is_left_out_is_not_replaced_and_the_rest_leaves_the_list() {
        let mut results = Results { both: true, ..Results::default() };
        results.add(batch(&[("a", 2), ("b", 1)]));
        let rows = [Row::File(0), Row::Line(0, 0), Row::New(0, 0), Row::Line(0, 1), Row::New(0, 1)];
        assert_eq!(results.rows[..5], rows);
        assert_eq!(
            (results.step(1), results.step(-1), results.step(9)),
            (Some(3), Some(1), Some(6))
        );
        assert_eq!(results.tally(), Tally { times: 6, files: 2, stuck: 0 });

        results.leave_out(Row::Line(0, 0));
        results.leave_out(Row::File(1));
        assert!(results.is_out(0, 0) && !results.is_file_out(0) && results.is_file_out(1));
        assert_eq!(results.tally(), Tally { times: 2, files: 1, stuck: 0 });
        assert_eq!(results.orders(Which::File(1)), []);
        let orders = results.orders(Which::All);
        assert_eq!(orders, [Order { path: "a".into(), digest: 1, lines: vec![2] }]);
        results.replaced(&orders, &[]);
        assert_eq!(results.lines, 3, "lo que no se ha cambiado sigue");

        results.leave_out(Row::File(1));
        results.files[0].hits[1].whole = None;
        assert_eq!(results.tally(), Tally { times: 2, files: 1, stuck: 1 });
        results.show_both(false);
        assert_eq!(results.rows.len(), 5);
    }
}
