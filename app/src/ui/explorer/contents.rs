use std::{collections::HashSet, ops::Range, path::Path, time::Duration};

use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, HighlightStyle, ScrollStrategy, Stateful,
    StyledText, Task, UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list,
};
use stardust_texts::t;

use super::{NAME_CHARS, PAGE, PageDown, PageUp, line, name};
use crate::{
    files::Root,
    search::{Ask, Batch, Hit, Matches, Search, Wrong, excerpt, literal},
    text::{clean, count},
    theme::*,
    ui::{
        Confirm, SelectDown, SelectUp,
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
const FOLDER: usize = 24;
const WAITING: usize = 4;

actions!(contents, [MatchCase, WholeWord, UseExpression]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    File(usize),
    Line(usize, usize),
}

#[derive(Default)]
struct Results {
    files: Vec<Matches>,
    folded: HashSet<usize>,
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
            self.rows.push(Row::File(ix));
            self.rows.extend((0..file.hits.len()).map(|hit| Row::Line(ix, hit)));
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
        let open = |ix: &usize| !self.folded.contains(ix);
        let rows = self.files.iter().enumerate().flat_map(|(ix, matches)| {
            let hits = if open(&ix) { matches.hits.len() } else { 0 };
            [Row::File(ix)].into_iter().chain((0..hits).map(move |hit| Row::Line(ix, hit)))
        });
        self.rows = rows.collect();
        self.picked = self.rows.iter().position(|row| *row == Row::File(file));
    }

    fn step(&mut self, by: isize) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        self.picked = Some(self.picked?.saturating_add_signed(by).min(last));
        self.picked
    }
}

impl Contents {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(contents.search), 1, cx).bare());
        let only = cx.new(|cx| TextInput::new(|| t!(contents.only), 1, cx).bare());
        for input in [&query, &only] {
            cx.subscribe(input, |this, _, _: &Changed, cx| this.start(cx)).detach();
        }
        Self {
            root: None,
            focus: cx.focus_handle(),
            query,
            only,
            case: false,
            word: false,
            expression: false,
            results: Results::default(),
            old: false,
            state: State::Quiet,
            running: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub fn go(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(root) {
            self.root = Some(root.clone());
            self.results = Results::default();
            (self.running, self.state) = (None, State::Paused);
            cx.notify();
        }
    }

    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.query.focus_handle(cx), cx);
        self.query.update(cx, |query, cx| query.select_all(&SelectAll, window, cx));
        self.start(cx);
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
        cx.notify();
        let ask = self.ask(cx);
        let Some(root) = self.root.clone().filter(|_| !ask.text.is_empty()) else {
            (self.results, self.running) = (Results::default(), None);
            self.state = State::Quiet;
            return;
        };
        (self.old, self.results.picked) = (true, None);
        self.state = State::Searching;
        self.running = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let search = cx.background_spawn(async move { Search::new(&ask) }).await;
            let search = match search {
                Ok(search) => search,
                Err(wrong) => {
                    let _ = this.update(cx, |this, cx| this.end(State::Wrong(wrong), cx));
                    return;
                }
            };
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
            (self.old, self.results) = (false, Results::default());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.results.add(batch);
        cx.notify();
    }

    fn end(&mut self, state: State, cx: &mut Context<Self>) {
        if self.old {
            (self.old, self.results) = (false, Results::default());
        }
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
            Row::Line(file, hit) => {
                self.results.picked = Some(ix);
                let Some(root) = self.root.clone() else { return };
                let matches = &self.results.files[file];
                let line = matches.hits[hit].line;
                let open = OpenFile { root, path: matches.path.clone(), lines: Some(line..=line) };
                window.dispatch_action(Box::new(open), cx);
            }
        }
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
                let files = t!(contents.files, n = results.files.len());
                let more = if *state == State::Searching { "…" } else { "" };
                Some(small(
                    t!(contents.found, lines = lines, files = files) + more,
                    COLOR_TEXT_MUTED,
                ))
            }
        };
        let cut = results.cut.then(|| small(t!(contents.cut).into(), COLOR_SEMANTIC_CHECKPOINT));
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
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let picked = self.results.picked == Some(ix);
        let row = line(ix, picked, true)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.press(ix, window, cx)));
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
                            .flex_none()
                            .text_size(SMALL)
                            .child(count(matches.hits.len() as u64) + more),
                    )
            }
            Row::Line(file, hit) => {
                let Hit { line, text, marks } = &self.results.files[file].hits[hit];
                let whole = gpui::SharedString::from(text.clone());
                let far =
                    marks.first().is_some_and(|mark| text[..mark.start].chars().count() > FAR);
                let (text, marks) = excerpt(text, marks, if far { NEAR } else { FAR }, SHOWN);
                let look = HighlightStyle {
                    color: Some(COLOR_TEXT_PRIMARY.into()),
                    background_color: Some(fade(COLOR_SEMANTIC_CHECKPOINT, 0.28).into()),
                    ..HighlightStyle::default()
                };
                let marks: Vec<_> = marks.into_iter().map(|mark| (mark, look)).collect();
                row.pl_2()
                    .gap_2()
                    .tooltip(move |_, cx| tip_view(whole.clone(), cx))
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(32.))
                            .text_right()
                            .text_color(COLOR_SYNTAX_COMMENT)
                            .child(line.to_string()),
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
            }
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        let whole = div().flex_1().min_h_0().px_2().pb_2();
        if self.results.rows.is_empty() {
            let text = match self.state {
                State::Done => t!(contents.none),
                State::Quiet => t!(contents.hint),
                _ => return whole,
            };
            return whole.child(placeholder(text));
        }
        let rows = cx.processor(|this, range: Range<usize>, _, cx| {
            range.map(|ix| this.row(ix, cx)).collect()
        });
        let list = uniform_list("found", self.results.rows.len(), rows);
        let list = list.track_scroll(&self.scroll).size_full();
        whole.when(self.old, |d| d.opacity(0.5)).child(list)
    }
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
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.field("search", &self.query).child(self.choices(cx)))
            .child(self.field("folder", &self.only))
            .child(self.told())
            .child(self.body(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(files: &[(&str, usize)]) -> Batch {
        let hit = |ix| Hit { line: ix + 1, text: "uno".into(), marks: vec![] };
        let matches = |(path, n): &(&str, usize)| Matches {
            path: (*path).into(),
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
}
