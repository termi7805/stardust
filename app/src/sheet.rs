use std::{
    ops::{Range, RangeInclusive},
    sync::Arc,
};

use crate::{
    edits::{Caret, Change, Edit, History},
    files::{self, Known, Refusal, Stamp, Text, Trouble},
    page::{Lines, Page, Rows},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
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

#[derive(Clone, Copy)]
enum Show {
    Near,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Changed,
    Gone,
}

#[derive(Default)]
pub struct Sheet {
    pub page: Option<(Arc<Page>, Rows)>,
    pub lossy: bool,
    pub trouble: Option<Trouble>,
    pub stamp: Option<Stamp>,
    pub conflict: Option<Conflict>,
    pub unsaved: Option<Trouble>,
    pub anchor: usize,
    pub head: usize,
    pub top: f64,
    pub marked: Option<Range<usize>>,
    aim: Option<Lines>,
    mark: Option<(usize, usize)>,
    column: Option<usize>,
    show: Option<Show>,
    history: History,
    digest: u64,
    adopting: bool,
    place: Option<Place>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    top: (usize, usize),
    anchor: (usize, usize),
    head: (usize, usize),
}

pub struct Fresh {
    pub page: Arc<Page>,
    rows: Rows,
    lossy: bool,
    moved: Vec<usize>,
}

pub type Reading = Result<(u64, Option<Fresh>), Trouble>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct News {
    pub replaced: bool,
    pub touched: bool,
    pub trouble: bool,
}

pub struct Saving {
    pub page: Arc<Page>,
    pub known: Option<Known>,
    at: u64,
}

#[derive(Default)]
pub struct Matches(Vec<Range<u32>>);

impl Fresh {
    pub fn of(
        text: Text,
        old: Option<&Page>,
        spots: &[usize],
        width: usize,
    ) -> (u64, Option<Self>) {
        let digest = files::digest(&text.content);
        if old.is_some_and(|old| old.text == text.content) {
            return (digest, None);
        }
        let page = Page::new(text.content);
        let moved = old.map_or(vec![], |old| old.follow(&page, spots));
        let rows = page.wrap(width);
        (digest, Some(Self { page: Arc::new(page), rows, lossy: text.lossy, moved }))
    }

    pub fn top_line(&self) -> usize {
        self.moved.first().map_or(0, |at| self.page.line_of(*at))
    }
}

impl Sheet {
    pub fn of(text: String) -> Self {
        let page = Page::new(text);
        let (rows, end) = (page.wrap(usize::MAX), page.text.len());
        Self { page: Some((Arc::new(page), rows)), anchor: end, head: end, ..Self::default() }
    }

    pub fn forget(&mut self) {
        self.history = History::default();
    }

    pub fn selected(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn select(&mut self, range: Range<usize>, show: Show) {
        (self.anchor, self.head) = (range.start, range.end);
        (self.column, self.show) = (None, Some(show));
    }

    pub fn show(&mut self, range: Range<usize>) {
        self.select(range, Show::Center);
    }

    pub fn is_moving(&self) -> bool {
        self.show.is_some()
    }

    fn row_span(&self, row: usize) -> Option<(f64, f64)> {
        let (page, rows) = self.page.as_ref()?;
        let start = rows.start_of(row);
        let next = if row + 1 < rows.len() { rows.start_of(row + 1) } else { page.text.len() };
        Some((start as f64, (next - start).max(1) as f64))
    }

    pub fn top_at(&self) -> f64 {
        let span = self.row_span(self.top.max(0.) as usize);
        span.map_or(0., |(start, len)| start + self.top.fract() * len)
    }

    pub fn show_top(&mut self, at: f64, height: f64) {
        let Some((_, rows)) = &self.page else { return };
        let row = rows.row_of(at.max(0.) as usize);
        let Some((start, len)) = self.row_span(row) else { return };
        let within = ((at - start) / len).clamp(0., 0.999);
        self.top = (row as f64 + within).min(self.last_top(height));
    }

    pub fn last_top(&self, height: f64) -> f64 {
        self.page.as_ref().map_or(0., |(_, rows)| (rows.len() as f64 - height).max(0.))
    }

    pub fn select_all(&mut self) {
        if let Some((page, _)) = &self.page {
            (self.anchor, self.head) = (0, page.text.len());
        }
    }

    pub fn go(&mut self, lines: &Lines) {
        let Some((page, _)) = &self.page else {
            self.aim = Some(lines.clone());
            return;
        };
        let line = |n: usize| page.start_of(n.clamp(1, page.len()) - 1);
        let (first, last) = (line(*lines.start()), line(*lines.end()));
        self.mark = (*lines.start() <= page.len()).then_some((first, last));
        self.select(first..first, Show::Center);
    }

    pub fn aim_line(&self) -> Option<usize> {
        let aimed = self.aim.as_ref().map(|lines| lines.start().saturating_sub(1));
        aimed.or(self.place.map(|place| place.top.0))
    }

    pub fn leave(&self) -> Option<Place> {
        let (page, rows) = self.page.as_ref()?;
        let spot = |at: usize| (page.line_of(at), at - page.start_of(page.line_of(at)));
        let top = rows.start_of(self.top as usize);
        Some(Place { top: spot(top), anchor: spot(self.anchor), head: spot(self.head) })
    }

    pub fn return_to(&mut self, place: Place) {
        let Some((page, rows)) = &self.page else {
            self.place = Some(place);
            return;
        };
        let at = |(line, column): (usize, usize)| {
            let line = page.line(line.min(page.len() - 1));
            page.text.floor_char_boundary((line.start + column).min(line.end))
        };
        self.top = rows.row_of(at(place.top)) as f64;
        (self.anchor, self.head) = (at(place.anchor), at(place.head));
        (self.column, self.show) = (None, None);
    }

    pub fn marked_lines(&self) -> Option<RangeInclusive<usize>> {
        let ((page, _), (first, last)) = (self.page.as_ref()?, self.mark?);
        Some(first..=page.line(page.line_of(last)).end)
    }

    pub fn spots(&self) -> Vec<usize> {
        let top = self.page.as_ref().map_or(0, |(_, rows)| rows.start_of(self.top as usize));
        let mark = self.mark.unwrap_or_default();
        vec![top, self.anchor, self.head, mark.0, mark.1]
    }

    pub fn rewrap(&mut self, rows: Rows) {
        let Some((_, old)) = &mut self.page else { return };
        let row = rows.row_of(old.start_of(self.top as usize));
        self.top = row as f64 + self.top.fract();
        *old = rows;
    }

    pub fn place(&mut self, height: f64) {
        let Some((_, rows)) = &self.page else { return };
        let row = rows.row_of(self.head) as f64;
        match self.show.take() {
            Some(Show::Near) => self.top = self.top.max(row + 1. - height).min(row),
            Some(Show::Center) if row < self.top || row + 2. > self.top + height => {
                self.top = row - (height / 3.).floor();
            }
            _ => {}
        }
        self.top = self.top.min(rows.len() as f64 - height).max(0.);
    }

    pub fn roll(&mut self, by: f64, height: f64) -> bool {
        let Some((_, rows)) = &self.page else { return false };
        let last = (rows.len() as f64 - height).max(0.);
        let top = (self.top + by).clamp(0., last);
        std::mem::replace(&mut self.top, top) != top
    }

    pub fn press(&mut self, at: usize, clicks: usize, shift: bool) {
        let Some((page, _)) = &self.page else { return };
        let range = match clicks {
            2 => page.word_at(at),
            3.. => page.line(page.line_of(at)),
            _ if shift => self.anchor..at,
            _ => at..at,
        };
        (self.anchor, self.head) = (range.start, range.end);
        (self.mark, self.column, self.marked) = (None, None, None);
        self.seal();
    }

    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.seal();
        self.select(if extend { self.anchor } else { at }..at, Show::Near);
    }

    pub fn stretch(&mut self, at: usize) -> bool {
        if self.head == at {
            return false;
        }
        (self.head, self.column) = (at, None);
        true
    }

    pub fn travel(&mut self, motion: Motion, extend: bool, height: usize) {
        let (to, column) = self.target(motion, extend, height);
        match motion {
            Motion::PageUp => self.top -= height as f64,
            Motion::PageDown => self.top += height as f64,
            _ => {}
        }
        let anchor = if extend { self.anchor } else { to };
        self.seal();
        self.select(anchor..to, Show::Near);
        self.column = column;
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

    pub fn dirty(&self) -> bool {
        self.history.dirty() || self.conflict.is_some()
    }

    pub fn editable(&self) -> Option<&Arc<Page>> {
        self.page.as_ref().map(|(page, _)| page).filter(|_| !self.lossy)
    }

    pub fn copied(&self) -> Option<String> {
        let (page, _) = self.page.as_ref()?;
        Some(page.text[self.selected()].to_owned()).filter(|text| !text.is_empty())
    }

    pub fn pasted(&self, text: &str) -> Option<String> {
        Some(text.replace("\r\n", "\n").replace('\n', self.editable()?.line_break()))
    }

    pub fn newline(&self) -> Option<String> {
        let page = self.editable()?;
        Some(format!("{}{}", page.line_break(), page.margin(self.selected().start)))
    }

    pub fn erasing(&self, to: impl FnOnce(&Page, usize) -> usize) -> Option<Range<usize>> {
        let page = self.editable()?;
        let selected = self.selected();
        if !selected.is_empty() {
            return Some(selected);
        }
        let to = to(page, self.head);
        Some(self.head.min(to)..self.head.max(to))
    }

    fn put(&mut self, range: &Range<usize>, text: &str) -> Option<String> {
        let (page, rows) = self.page.as_ref()?;
        if (page.text.len() - range.len() + text.len()) as u64 > files::MAX_BYTES {
            self.unsaved = Some(Trouble::TooBig);
            return None;
        }
        let new = Arc::new(page.edited(range.clone(), text));
        let rows = new.rewrap(rows, page, range, text.len());
        let removed = page.text[range.clone()].to_owned();
        self.page = Some((new, rows));
        (self.mark, self.aim) = (None, None);
        (self.adopting, self.unsaved) = (false, None);
        self.top = self.top.max(0.);
        Some(removed)
    }

    pub fn caret(&self) -> Caret {
        Caret { anchor: self.anchor, head: self.head }
    }

    fn record(
        &mut self,
        range: Range<usize>,
        text: &str,
        after: Option<Caret>,
        composing: bool,
    ) -> Option<usize> {
        let before = self.caret();
        if range.is_empty() && text.is_empty() {
            return None;
        }
        let removed = self.put(&range, text)?;
        let (at, inserted) = (range.start, text.to_owned());
        self.history.record(Edit { at, removed, inserted, before, after, composing });
        let end = at + text.len();
        let caret = after.unwrap_or(Caret { anchor: end, head: end });
        self.select(caret.anchor..caret.head, Show::Near);
        Some(text.len())
    }

    pub fn change(&mut self, change: Change) -> Option<(Range<usize>, usize)> {
        let Change { range, text, caret } = change;
        self.marked = None;
        self.seal();
        let added = self.record(range.clone(), &text, Some(caret), false)?;
        self.seal();
        Some((range, added))
    }

    pub fn write(&mut self, range: Range<usize>, text: &str) -> Option<usize> {
        self.marked = None;
        self.record(range, text, None, false)
    }

    pub fn compose(
        &mut self,
        range: Range<usize>,
        text: &str,
        selected: Option<Range<usize>>,
    ) -> Option<usize> {
        self.marked = None;
        let start = range.start;
        let added = self.record(range, text, None, true)?;
        if added > 0 {
            self.marked = Some(start..start + added);
            if let Some(selected) = selected {
                let at = |units| start + bytes_before(text, units);
                self.select(at(selected.start)..at(selected.end), Show::Near);
            }
        }
        Some(added)
    }

    pub fn turn(&mut self, back: bool) -> Option<(Range<usize>, usize)> {
        self.marked = None;
        let change = if back { self.history.undo() } else { self.history.redo() };
        let Change { range, text, caret } = change?;
        self.put(&range, &text)?;
        self.select(caret.anchor..caret.head, Show::Near);
        Some((range, text.len()))
    }

    pub fn seal(&mut self) {
        self.history.seal();
    }

    pub fn adopt(&mut self) {
        self.adopting = true;
    }

    fn settle(&mut self) {
        let at = self.history.at();
        self.history.save(at);
        (self.conflict, self.adopting, self.unsaved) = (None, false, None);
    }

    pub fn receive(&mut self, stamp: Option<Stamp>, reading: Reading, before: &[usize]) -> News {
        self.stamp = stamp;
        let kept = self.dirty() && !self.adopting;
        let conflict = self.conflict;
        let mut replaced = false;
        let trouble = match reading {
            Ok((digest, None)) => {
                self.digest = digest;
                self.settle();
                None
            }
            Ok((digest, Some(_))) if kept => {
                self.conflict = (digest != self.digest).then_some(Conflict::Changed);
                None
            }
            Err(Trouble::Missing) if kept => {
                self.conflict = Some(Conflict::Gone);
                None
            }
            Ok((digest, Some(fresh))) => {
                self.replace(fresh, before);
                (self.digest, replaced) = (digest, true);
                None
            }
            Err(trouble) => Some(trouble),
        };
        self.adopting = false;
        let touched = self.conflict != conflict || kept != self.dirty();
        let news = News { replaced, touched, trouble: self.trouble != trouble };
        self.trouble = trouble;
        news
    }

    fn replace(&mut self, Fresh { page, rows, lossy, moved }: Fresh, before: &[usize]) {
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
                before: self.caret(),
                after: None,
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
        (self.column, self.lossy, self.marked) = (None, lossy, None);
        self.page = Some((page, rows));
        if let Some(place) = self.place.take() {
            self.return_to(place);
        }
        if let Some(lines) = self.aim.take() {
            self.go(&lines);
        }
    }

    pub fn save(&mut self, force: bool) -> Option<Saving> {
        let page = self.editable()?.clone();
        if !self.dirty() || (self.conflict.is_some() && !force) {
            return None;
        }
        self.seal();
        self.adopting = false;
        let known = (!force).then_some(Known { stamp: self.stamp, digest: self.digest });
        Some(Saving { page, known, at: self.history.at() })
    }

    pub fn saved(&mut self, saving: &Saving, result: Result<(Stamp, u64), Refusal>) {
        match result {
            Ok((stamp, digest)) => {
                self.history.save(saving.at);
                (self.stamp, self.digest) = (Some(stamp), digest);
                (self.conflict, self.unsaved, self.trouble) = (None, None, None);
            }
            Err(Refusal::Changed) => self.conflict = Some(Conflict::Changed),
            Err(Refusal::Gone) => self.conflict = Some(Conflict::Gone),
            Err(Refusal::Trouble(trouble)) => self.unsaved = Some(trouble),
        }
    }

    pub fn passage(&self) -> Option<(&Page, Range<usize>)> {
        let page = self.editable()?;
        let selected = self.selected();
        let end = page.line(page.line_of(selected.end)).end.max(selected.end);
        Some((page, page.start_of(page.line_of(selected.start))..end))
    }

    pub fn utf8(&self, range: &Range<usize>) -> Range<usize> {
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

    pub fn utf16(&self, range: &Range<usize>) -> Range<usize> {
        let Some((page, passage)) = self.passage() else { return 0..0 };
        let offset = |at: usize| {
            let at = at.clamp(passage.start, passage.end);
            page.text[passage.start..at].encode_utf16().count()
        };
        offset(range.start)..offset(range.end)
    }

    pub fn select_utf16(&mut self, range: &Range<usize>) {
        self.select(self.utf8(range), Show::Near);
    }

    pub fn written(&self, range: Option<Range<usize>>) -> Range<usize> {
        let range = range.map(|range| self.utf8(&range));
        range.or(self.marked.clone()).unwrap_or(self.selected())
    }
}

fn bytes_before(text: &str, units: usize) -> usize {
    let mut seen = 0;
    let past = |c: &char| {
        seen += c.len_utf16();
        seen <= units
    };
    text.chars().take_while(past).map(char::len_utf8).sum()
}

impl Matches {
    pub fn new(found: Vec<Range<u32>>) -> Self {
        Self(found)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn shift(&mut self, range: &Range<usize>, added: usize) {
        self.0.retain_mut(|found| {
            if found.start as usize >= range.end {
                let moved = |at: u32| (at as usize - range.end + range.start + added) as u32;
                *found = moved(found.start)..moved(found.end);
                return true;
            }
            found.end as usize <= range.start
        });
    }

    pub fn current(&self, selected: &Range<usize>) -> (usize, bool) {
        let ix = self.0.partition_point(|m| (m.start as usize) < selected.start);
        (ix, self.0.get(ix).is_some_and(|m| wide(m) == *selected))
    }

    pub fn step(&self, by: isize, selected: &Range<usize>) -> Option<Range<usize>> {
        let (ix, on) = self.current(selected);
        let ix = ix as isize + if by > 0 && !on { 0 } else { by };
        let len = self.0.len() as isize;
        (len > 0).then(|| wide(&self.0[ix.rem_euclid(len) as usize]))
    }

    pub fn within(&self, range: &Range<usize>) -> impl Iterator<Item = Range<usize>> {
        let next = self.0.partition_point(|m| m.end as usize <= range.start);
        let end = range.end;
        self.0[next..].iter().map(wide).take_while(move |m| m.start < end)
    }
}

fn wide(found: &Range<u32>) -> Range<usize> {
    found.start as usize..found.end as usize
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::files::{Reach, Root};

    const FACE: &str = "👩‍👩‍👧";

    fn text(content: &str) -> Text {
        Text { path: "a.rs".into(), content: content.into(), lossy: false }
    }

    fn hear(sheet: &mut Sheet, content: &str) -> News {
        let before = sheet.spots();
        let old = sheet.page.as_ref().map(|(page, _)| page.clone());
        let fresh = Fresh::of(text(content), old.as_deref(), &before, 80);
        sheet.receive(None, Ok(fresh), &before)
    }

    fn sheet(content: &str) -> Sheet {
        let mut sheet = Sheet::default();
        assert_eq!(hear(&mut sheet, content), News { replaced: true, ..News::default() });
        sheet
    }

    fn shown(sheet: &Sheet) -> &str {
        &sheet.page.as_ref().unwrap().0.text
    }

    fn at(sheet: &mut Sheet, anchor: usize, head: usize) {
        (sheet.anchor, sheet.head) = (anchor, head);
    }

    fn write(sheet: &mut Sheet, text: &str) {
        sheet.write(sheet.selected(), text).unwrap();
    }

    #[test]
    fn the_top_is_found_again_from_its_place_in_the_text() {
        let mut sheet = sheet("uno\n\ndos ñ\ntres\n");
        for top in [0., 0.25, 1., 2.5, 4.] {
            sheet.top = top;
            let at = sheet.top_at();
            sheet.top = 0.;
            sheet.show_top(at, 0.);
            assert!((sheet.top - top).abs() < 1e-6, "{top}: {}", sheet.top);
        }
        sheet.show_top(9999., 2.);
        assert_eq!(sheet.top, 3.);
        assert_eq!(Sheet::default().top_at(), 0.);
    }

    #[test]
    fn what_is_written_replaces_the_selection_and_can_be_undone() {
        let mut sheet = sheet("uno dos\n");
        at(&mut sheet, 7, 4);
        write(&mut sheet, "ñ😀");
        assert_eq!((shown(&sheet), sheet.selected(), sheet.dirty()), ("uno ñ😀\n", 10..10, true));
        assert_eq!(sheet.turn(true), Some((4..10, 3)));
        assert_eq!((shown(&sheet), sheet.anchor, sheet.head), ("uno dos\n", 7, 4));
        assert!(!sheet.dirty());
        sheet.turn(false).unwrap();
        assert_eq!((shown(&sheet), sheet.selected()), ("uno ñ😀\n", 10..10));
        assert_eq!(sheet.write(10..10, ""), None);
    }

    #[test]
    fn each_line_action_is_one_step_and_comes_back_with_its_selection() {
        use crate::{
            lines::{Way, comment, duplicate, indent, outdent, shift},
            pairs::{Typed, opened, typed},
            syntax::{Here, Remark},
        };
        type Run = fn(&Page, Caret) -> Option<Change>;
        let actions: [(Run, &str); 10] = [
            (|p, c| comment(p, c, Remark::Line("//")), "a\r\n\t// b\r\n\t// c\r\nd"),
            (|p, c| comment(p, c, Remark::Block("/*", "*/")), "a\r\n\t/* b\r\n\tc */\r\nd"),
            (indent, "a\r\n\t\tb\r\n\t\tc\r\nd"),
            (outdent, "a\r\nb\r\nc\r\nd"),
            (|p, c| shift(p, c, Way::Up), "\tb\r\n\tc\r\na\r\nd"),
            (|p, c| shift(p, c, Way::Down), "a\r\nd\r\n\tb\r\n\tc"),
            (|p, c| duplicate(p, c, Way::Up), "a\r\n\tb\r\n\tc\r\n\tb\r\n\tc\r\nd"),
            (|p, c| duplicate(p, c, Way::Down), "a\r\n\tb\r\n\tc\r\n\tb\r\n\tc\r\nd"),
            (
                |p, c| match typed(p, c, "(", &[], Here::plain)? {
                    Typed::Around(change) => Some(change),
                    _ => None,
                },
                "a\r\n\t(b\r\n\t)c\r\nd",
            ),
            (|_, _| opened(&Page::new("{}".into()), 1), "a\n    \n\r\n\tb\r\n\tc\r\nd"),
        ];
        for (action, wanted) in actions {
            let mut sheet = sheet("a\r\n\tb\r\n\tc\r\nd");
            at(&mut sheet, 8, 4);
            let change = action(sheet.editable().unwrap(), sheet.caret()).unwrap();
            sheet.change(change).unwrap();
            assert_eq!(shown(&sheet), wanted);
            let after = sheet.caret();
            write(&mut sheet, "x");
            sheet.turn(true).unwrap();
            assert_eq!((shown(&sheet), sheet.caret()), (wanted, after));
            sheet.turn(true).unwrap();
            assert_eq!(shown(&sheet), "a\r\n\tb\r\n\tc\r\nd");
            assert_eq!((sheet.anchor, sheet.head, sheet.dirty()), (8, 4, false));
            sheet.turn(false).unwrap();
            assert_eq!((shown(&sheet), sheet.caret()), (wanted, after), "rehacer lo deja igual");
        }
    }

    #[test]
    fn a_closed_text_opens_again_where_it_was() {
        let long: String = (0..60).map(|n| format!("línea {n}\n")).collect();
        let mut old = sheet(&long);
        old.show_top(long.find("línea 30").unwrap() as f64, 10.);
        let word = long.find("línea 33").unwrap();
        at(&mut old, word + 6, word);
        let place = old.leave().unwrap();
        let back = |content: &str| {
            let mut new = Sheet::default();
            new.return_to(place);
            assert_eq!(new.aim_line(), Some(30));
            hear(&mut new, content);
            new.place(10.);
            new
        };
        let new = back(&long);
        assert_eq!((new.top, new.anchor, new.head), (30., word + 6, word));
        let short = back("ñ\nñ");
        assert_eq!((short.top, short.anchor, short.head), (0., 5, 3), "ahora es más corto");
        assert_eq!(Sheet::default().leave(), None);
    }

    #[test]
    fn a_field_starts_at_its_end_with_nothing_to_undo() {
        let mut sheet = Sheet::of("uno\ndos".into());
        assert_eq!((sheet.selected(), sheet.turn(true)), (7..7, None));
        write(&mut sheet, "!");
        sheet.forget();
        assert_eq!((sheet.turn(true), shown(&sheet)), (None, "uno\ndos!"));
        let mut empty = Sheet::of(String::new());
        write(&mut empty, "ñ");
        assert_eq!((empty.turn(true), shown(&empty)), (Some((0..2, 0)), ""));
    }

    #[test]
    fn moving_the_cursor_ends_the_step_and_can_extend_the_selection() {
        let mut sheet = Sheet::of("uno".into());
        write(&mut sheet, "s");
        sheet.move_to(0, false);
        sheet.move_to(4, false);
        write(&mut sheet, "x");
        sheet.turn(true).unwrap();
        assert_eq!(shown(&sheet), "unos");
        sheet.move_to(1, true);
        assert_eq!((sheet.anchor, sheet.head), (4, 1));
        sheet.travel(Motion::WordLeft, true, 1);
        assert_eq!(sheet.selected(), 0..4);
        sheet.press(2, 2, false);
        assert_eq!(sheet.selected(), 0..4);
    }

    #[test]
    fn deleting_takes_whole_letters_and_the_selection_first() {
        let mut sheet = sheet(&format!("a{FACE}e\u{301}"));
        let end = shown(&sheet).len();
        at(&mut sheet, end, end);
        assert_eq!(sheet.erasing(Page::before), Some(end - 3..end));
        at(&mut sheet, 1, 1);
        assert_eq!(sheet.erasing(Page::after), Some(1..1 + FACE.len()));
        at(&mut sheet, end, 0);
        assert_eq!(sheet.erasing(Page::after), Some(0..end));
        assert_eq!(sheet.copied().as_deref(), Some(shown(&sheet)));
        at(&mut sheet, 1, 1);
        assert_eq!(sheet.copied(), None);
    }

    #[test]
    fn new_lines_follow_the_file() {
        let mut sheet = sheet("a\r\n  b\r\n");
        at(&mut sheet, 6, 6);
        assert_eq!(sheet.newline().as_deref(), Some("\r\n  "));
        assert_eq!(sheet.pasted("x\ny\r\nz").as_deref(), Some("x\r\ny\r\nz"));
    }

    #[test]
    fn a_file_with_strange_bytes_is_read_but_not_edited() {
        let mut sheet = Sheet::default();
        let fresh = Fresh::of(Text { lossy: true, ..text("a\u{fffd}") }, None, &[], 80);
        sheet.receive(None, Ok(fresh), &[]);
        sheet.select_all();
        assert_eq!(sheet.copied().as_deref(), Some("a\u{fffd}"));
        assert!(sheet.editable().is_none() && sheet.save(true).is_none());
        assert_eq!((sheet.newline(), sheet.erasing(Page::before)), (None, None));
    }

    #[test]
    fn a_text_over_the_limit_is_refused_and_nothing_changes() {
        let mut sheet = sheet(&"x".repeat(files::MAX_BYTES as usize));
        assert_eq!(sheet.write(0..0, "y"), None);
        assert_eq!((sheet.unsaved.clone(), sheet.dirty()), (Some(Trouble::TooBig), false));
        assert_eq!(sheet.compose(0..0, "é", None), None);
        assert_eq!(sheet.marked, None);
        assert_eq!(sheet.write(0..1, "y"), Some(1));
        assert_eq!(sheet.unsaved, None);
    }

    #[test]
    fn moving_keeps_the_column_and_leaves_the_selection_by_its_side() {
        let mut sheet = sheet(&format!("abcdef\n{FACE}\n\nabcdef"));
        at(&mut sheet, 4, 4);
        let mut go = |motion, extend| {
            sheet.travel(motion, extend, 2);
            (sheet.anchor, sheet.head)
        };
        let second = 7 + FACE.len();
        assert_eq!(go(Motion::Down, false), (7, 7));
        assert_eq!(go(Motion::Down, false), (second + 1, second + 1));
        assert_eq!(go(Motion::Down, false), (second + 6, second + 6));
        assert_eq!(go(Motion::Up, true), (second + 6, second + 1));
        assert_eq!(go(Motion::Right, false), (second + 6, second + 6));
        assert_eq!(go(Motion::Top, true), (second + 6, 0));
        assert_eq!(go(Motion::Left, false), (0, 0));
        assert_eq!(go(Motion::Up, false), (0, 0));
        assert_eq!(go(Motion::End, false), (6, 6));
        assert_eq!(go(Motion::Bottom, false), (second + 8, second + 8));
    }

    #[test]
    fn a_click_chooses_a_place_a_word_or_a_line() {
        let mut sheet = sheet("hola 😀 adiós\nfin");
        sheet.press(12, 1, false);
        assert_eq!(sheet.selected(), 12..12);
        sheet.press(1, 1, true);
        assert_eq!((sheet.anchor, sheet.head), (12, 1));
        sheet.press(12, 2, false);
        assert_eq!(&shown(&sheet)[sheet.selected()], "adiós");
        sheet.press(12, 3, false);
        assert_eq!(&shown(&sheet)[sheet.selected()], "hola 😀 adiós");
        assert!(sheet.stretch(0) && !sheet.stretch(0));
    }

    #[test]
    fn the_view_follows_the_caret_and_stays_inside() {
        let mut sheet = sheet(&"x\n".repeat(100));
        sheet.go(&(50..=52));
        sheet.place(10.);
        assert_eq!((sheet.top, sheet.marked_lines()), (46., Some(98..=103)));
        sheet.travel(Motion::Bottom, false, 9);
        sheet.place(10.);
        assert_eq!(sheet.top, 91.);
        assert!(!sheet.roll(5., 10.) && sheet.roll(-5.5, 10.));
        assert_eq!(sheet.top, 85.5);
        sheet.go(&(500..=500));
        assert_eq!((sheet.head, sheet.marked_lines()), (200, None));
    }

    #[test]
    fn the_keyboard_of_the_system_counts_in_utf16() {
        let mut sheet = sheet("nada\nañ😀b\nfin");
        at(&mut sheet, 8, 8);
        assert_eq!(sheet.passage().unwrap().1, 5..13);
        assert_eq!(sheet.utf16(&(6..13)), 1..5);
        assert_eq!(sheet.utf8(&(1..5)), 6..13);
        assert_eq!(sheet.utf8(&(3..3)), 12..12, "la mitad de un emoji es su final");
        assert_eq!(sheet.utf8(&(0..99)), 5..13);
        assert_eq!(sheet.utf16(&(0..99)), 0..5);
        for (at, _) in "añ😀b".char_indices() {
            let place = 5 + at..5 + at;
            assert_eq!(sheet.utf8(&sheet.utf16(&place)), place);
        }
        sheet.select_utf16(&(2..4));
        assert_eq!(sheet.copied().as_deref(), Some("😀"));
        assert_eq!((sheet.written(Some(0..1)), sheet.written(None)), (5..6, 8..12));
    }

    #[test]
    fn a_letter_being_composed_is_replaced_until_it_is_done() {
        let mut sheet = sheet("a😀");
        at(&mut sheet, 5, 5);
        assert_eq!(sheet.compose(5..5, "ka😀", Some(2..4)), Some(6));
        assert_eq!((sheet.marked.clone(), sheet.selected()), (Some(5..11), 7..11));
        let range = sheet.written(None);
        assert_eq!(sheet.compose(range, "か", None), Some(3));
        let range = sheet.written(None);
        assert_eq!(sheet.write(range, "蚊"), Some(3));
        assert_eq!((shown(&sheet), sheet.marked.clone()), ("a😀蚊", None));
        sheet.turn(true);
        assert_eq!(shown(&sheet), "a😀");
    }

    #[test]
    fn a_new_text_forgets_the_letter_being_composed() {
        let mut sheet = sheet("hola");
        at(&mut sheet, 4, 4);
        sheet.compose(4..4, "´", None);
        let saving = sheet.save(false).unwrap();
        sheet.saved(&saving, Err(Refusal::Changed));
        sheet.adopt();
        assert!(hear(&mut sheet, "x").replaced);
        let range = sheet.written(None);
        write(&mut sheet, "é");
        assert_eq!((range, shown(&sheet)), (1..1, "xé"));
    }

    #[test]
    fn matches_move_with_the_edits_and_the_broken_ones_go() {
        let mut sheet = sheet("año 😀 año\nAÑO");
        let found = |sheet: &Sheet| sheet.page.as_ref().unwrap().0.find("año");
        let mut matches = Matches::new(found(&sheet));
        let mut edit = |sheet: &mut Sheet, range: Range<usize>, text: &str| {
            let added = sheet.write(range.clone(), text).unwrap();
            matches.shift(&range, added);
            (matches.0.clone(), found(sheet))
        };
        let (moved, fresh) = edit(&mut sheet, 5..9, "ñ👩‍👩‍👧");
        assert_eq!((moved.len(), &moved), (3, &fresh));
        let (moved, fresh) = edit(&mut sheet, 0..0, "¡");
        assert_eq!(moved, fresh);
        let (moved, fresh) = edit(&mut sheet, 3..5, "");
        assert_eq!((moved.len(), moved), (2, fresh));
        let end = shown(&sheet).len();
        let (moved, fresh) = edit(&mut sheet, end..end, "!");
        assert_eq!(moved, fresh);
    }

    #[test]
    fn matches_are_walked_in_a_circle_from_the_caret() {
        let matches = Matches::new(vec![2..4, 6..8, 10..12]);
        let step = |by, selected| matches.step(by, &selected);
        assert_eq!((step(0, 5..5), step(1, 5..5)), (Some(6..8), Some(6..8)));
        assert_eq!((step(1, 6..8), step(-1, 6..8)), (Some(10..12), Some(2..4)));
        assert_eq!((step(1, 10..12), step(-1, 0..0)), (Some(2..4), Some(10..12)));
        assert_eq!((matches.current(&(6..8)), matches.current(&(6..7))), ((1, true), (1, false)));
        assert_eq!(matches.within(&(3..7)).collect::<Vec<_>>(), [2..4, 6..8]);
        assert_eq!(matches.within(&(4..6)).count(), 0);
        assert_eq!(Matches::default().step(1, &(0..0)), None);
    }

    #[test]
    fn a_clean_text_follows_the_file_and_keeps_its_place() {
        let mut sheet = sheet("a\nb\nfn uno\n");
        at(&mut sheet, 7, 10);
        assert_eq!(hear(&mut sheet, "a\nb\nfn uno\n"), News::default());
        let news = hear(&mut sheet, "😀\na\nb\nfn uno\n");
        assert_eq!(news, News { replaced: true, ..News::default() });
        assert_eq!((sheet.copied().as_deref(), sheet.dirty()), (Some("uno"), false));
        let news = sheet.receive(None, Err(Trouble::Missing), &[]);
        assert_eq!(news, News { trouble: true, ..News::default() });
        assert_eq!((sheet.conflict, &sheet.trouble), (None, &Some(Trouble::Missing)));
    }

    #[test]
    fn edits_are_kept_when_the_file_changes_until_the_person_decides() {
        let mut sheet = sheet("uno\n");
        write(&mut sheet, "mío ");
        let touched = News { touched: true, ..News::default() };
        assert_eq!(hear(&mut sheet, "otro\n"), touched);
        assert_eq!((shown(&sheet), sheet.conflict), ("mío uno\n", Some(Conflict::Changed)));
        assert!(sheet.save(false).is_none());
        assert_eq!(hear(&mut sheet, "otro\n"), News::default());
        assert_eq!(hear(&mut sheet, "uno\n"), touched);
        assert!(sheet.conflict.is_none() && sheet.dirty());
        assert_eq!(sheet.receive(None, Err(Trouble::Missing), &[]), touched);
        assert_eq!(sheet.conflict, Some(Conflict::Gone));
        sheet.adopt();
        assert!(hear(&mut sheet, "otro\n").replaced);
        assert_eq!((shown(&sheet), sheet.dirty()), ("otro\n", false));
        sheet.turn(true);
        assert_eq!((shown(&sheet), sheet.dirty()), ("mío uno\n", true));
    }

    #[test]
    fn the_same_text_on_disk_leaves_nothing_to_save() {
        let mut sheet = sheet("uno");
        write(&mut sheet, "x");
        hear(&mut sheet, "otro");
        assert_eq!(hear(&mut sheet, "xuno"), News { touched: true, ..News::default() });
        assert!(!sheet.dirty() && sheet.save(true).is_none());
    }

    #[test]
    fn writing_after_asking_for_the_other_text_keeps_mine() {
        let mut sheet = sheet("uno");
        write(&mut sheet, "x");
        hear(&mut sheet, "otro");
        sheet.adopt();
        write(&mut sheet, "y");
        assert!(!hear(&mut sheet, "otro").replaced);
        assert_eq!((shown(&sheet), sheet.conflict), ("xyuno", Some(Conflict::Changed)));
    }

    #[test]
    fn saving_while_the_file_changes_outside_loses_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let (root, path) = (Root::new(folder.path()), Path::new("a.rs"));
        let disk = |text: &str| fs::write(folder.path().join(path), text).unwrap();
        let read = || fs::read_to_string(folder.path().join(path)).unwrap();
        let look = |sheet: &mut Sheet| {
            let (before, old) = (sheet.spots(), sheet.page.as_ref().map(|(page, _)| page.clone()));
            let stamp = root.stamp(path, Reach::Project);
            let text = root.read_now(path, Reach::Project);
            let reading = text.map(|text| Fresh::of(text, old.as_deref(), &before, 80));
            sheet.receive(stamp, reading, &before)
        };
        let finish = |sheet: &mut Sheet, saving: Saving| {
            let text = &saving.page.text;
            let saved = root.save_now(path, Reach::Project, text, saving.known);
            sheet.saved(&saving, saved.map(|stamp| (stamp, files::digest(text))));
        };

        disk("uno 😀\n");
        let mut sheet = Sheet::default();
        look(&mut sheet);
        write(&mut sheet, "mío ");
        let saving = sheet.save(false).unwrap();
        disk("del agente\n");
        finish(&mut sheet, saving);
        assert_eq!((sheet.conflict, read().as_str()), (Some(Conflict::Changed), "del agente\n"));
        assert_eq!(shown(&sheet), "mío uno 😀\n");

        let saving = sheet.save(true).unwrap();
        write(&mut sheet, "más ");
        finish(&mut sheet, saving);
        assert_eq!((sheet.conflict, read().as_str()), (None, "mío uno 😀\n"));
        assert!(sheet.dirty(), "lo escrito durante el guardado sigue sin guardar");
        assert_eq!(look(&mut sheet), News::default());
        let saving = sheet.save(false).unwrap();
        finish(&mut sheet, saving);
        assert_eq!((sheet.dirty(), read().as_str()), (false, "mío más uno 😀\n"));

        write(&mut sheet, "fin ");
        let saving = sheet.save(false).unwrap();
        fs::remove_file(folder.path().join(path)).unwrap();
        finish(&mut sheet, saving);
        assert_eq!(sheet.conflict, Some(Conflict::Gone));
        let saving = sheet.save(true).unwrap();
        finish(&mut sheet, saving);
        assert_eq!((sheet.dirty(), read().as_str()), (false, "mío más fin uno 😀\n"));
    }
}
