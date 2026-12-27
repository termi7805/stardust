use std::{
    collections::HashMap,
    ops::{Range, RangeInclusive},
};

use regex::RegexBuilder;
use stardust_core::is_deceptive;
use unicode_segmentation::UnicodeSegmentation;

use crate::text::reveal;

pub type Lines = RangeInclusive<usize>;

const MIN_COLS: usize = 10;
const WORD_BYTES: usize = 512;
const NEAR: usize = 20;
const LOOKED: usize = 1000;

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub text: String,
    lines: Vec<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rows {
    pub width: usize,
    starts: Vec<u32>,
}

impl Page {
    pub fn new(text: String) -> Self {
        let breaks = text.bytes().enumerate().filter(|(_, b)| *b == b'\n');
        let lines = [0].into_iter().chain(breaks.map(|(at, _)| at as u32 + 1)).collect();
        Self { text, lines }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn line_of(&self, at: usize) -> usize {
        self.lines.partition_point(|start| *start as usize <= at) - 1
    }

    pub fn start_of(&self, line: usize) -> usize {
        self.lines[line.min(self.len() - 1)] as usize
    }

    pub fn line(&self, line: usize) -> Range<usize> {
        let end = self.lines.get(line + 1).map_or(self.text.len(), |next| *next as usize);
        self.printed(self.start_of(line)..end)
    }

    fn printed(&self, range: Range<usize>) -> Range<usize> {
        let text = &self.text[range.clone()];
        let shown = text.strip_suffix('\n').map_or(text, |t| t.strip_suffix('\r').unwrap_or(t));
        range.start..range.start + shown.len()
    }

    pub fn digits(&self) -> usize {
        (self.len().ilog10() as usize + 1).max(3)
    }

    pub fn wrap(&self, width: usize) -> Rows {
        let mut starts = Vec::with_capacity(self.len());
        self.wrap_lines(0..self.len(), width, &mut starts);
        starts.shrink_to_fit();
        Rows { width, starts }
    }

    fn wrap_lines(&self, lines: Range<usize>, width: usize, starts: &mut Vec<u32>) {
        let cols = width.saturating_sub(self.digits()).max(MIN_COLS);
        for line in lines {
            let range = self.line(line);
            starts.push(range.start as u32);
            let mut used = 0;
            for (i, c) in self.text[range.clone()].char_indices() {
                let cells = cells(c);
                if used + cells > cols && i > 0 {
                    starts.push((range.start + i) as u32);
                    used = 0;
                }
                used += cells;
            }
        }
    }

    pub fn edited(&self, range: Range<usize>, text: &str) -> Self {
        let mut whole = String::with_capacity(self.text.len() - range.len() + text.len());
        whole.push_str(&self.text[..range.start]);
        whole.push_str(text);
        whole.push_str(&self.text[range.end..]);
        let (first, last) = (self.line_of(range.start), self.line_of(range.end));
        let breaks = text.bytes().enumerate().filter(|(_, b)| *b == b'\n');
        let new = breaks.map(|(at, _)| (range.start + at) as u32 + 1);
        let moved = |at: &u32| (*at as usize - range.end + range.start + text.len()) as u32;
        let mut lines = Vec::with_capacity(self.len() + text.len() / 40 + 1);
        lines.extend_from_slice(&self.lines[..=first]);
        lines.extend(new);
        lines.extend(self.lines[last + 1..].iter().map(moved));
        Self { text: whole, lines }
    }

    pub fn rewrap(&self, rows: &Rows, old: &Self, range: &Range<usize>, added: usize) -> Rows {
        if self.digits() != old.digits() {
            return self.wrap(rows.width);
        }
        let (first, last) = (old.line_of(range.start), old.line_of(range.end));
        let to = self.line_of(range.start + added);
        let above = rows.starts.partition_point(|at| (*at as usize) < old.start_of(first));
        let below = match last + 1 < old.len() {
            true => rows.starts.partition_point(|at| (*at as usize) < old.start_of(last + 1)),
            false => rows.len(),
        };
        let moved = |at: &u32| (*at as usize - range.end + range.start + added) as u32;
        let mut starts = Vec::with_capacity(rows.len() + to - first + 1);
        starts.extend_from_slice(&rows.starts[..above]);
        self.wrap_lines(first..to + 1, rows.width, &mut starts);
        starts.extend(rows.starts[below..].iter().map(moved));
        Rows { width: rows.width, starts }
    }

    pub fn line_break(&self) -> &'static str {
        match self.lines.get(1) {
            Some(next) if self.text[..*next as usize].ends_with("\r\n") => "\r\n",
            _ => "\n",
        }
    }

    pub fn margin(&self, at: usize) -> &str {
        let start = self.start_of(self.line_of(at));
        let line = &self.text[start..at];
        &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
    }

    pub fn indent(&self) -> &'static str {
        let lines = (0..self.len().min(LOOKED)).map(|line| &self.text[self.line(line)]);
        let mut least = usize::MAX;
        for line in lines {
            if line.starts_with('\t') {
                return "\t";
            }
            let spaces = line.len() - line.trim_start_matches(' ').len();
            if (2..=8).contains(&spaces) && spaces < line.len() {
                least = least.min(spaces);
            }
        }
        if least > 8 { "    " } else { &"        "[..least] }
    }

    pub fn fragment(&self, line: usize, from: usize, to: Option<usize>) -> Range<usize> {
        let whole = self.line(line);
        let text = &self.text[whole.clone()];
        let at = |column: usize| {
            text.char_indices().nth(column).map_or(whole.end, |(at, _)| whole.start + at)
        };
        at(from)..to.map_or(whole.end, at)
    }

    pub fn row(&self, rows: &Rows, row: usize) -> Range<usize> {
        let end = rows.starts.get(row + 1).map_or(self.text.len(), |next| *next as usize);
        self.printed(rows.start_of(row)..end)
    }

    pub fn number(&self, rows: &Rows, row: usize) -> Option<usize> {
        let start = rows.start_of(row);
        let line = self.line_of(start);
        (self.start_of(line) == start).then_some(line + 1)
    }

    pub fn column(&self, rows: &Rows, at: usize) -> usize {
        self.text[rows.start_of(rows.row_of(at))..at].chars().map(cells).sum()
    }

    pub fn at_column(&self, rows: &Rows, row: usize, column: usize) -> usize {
        let range = self.row(rows, row);
        let text = &self.text[range.clone()];
        let mut used = 0;
        for (i, letter) in text.grapheme_indices(true) {
            used += letter.chars().map(cells).sum::<usize>();
            if used > column {
                return range.start + i;
            }
        }
        rows.hold(row, range.end, text)
    }

    pub fn shown_at(&self, range: &Range<usize>, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at.clamp(range.start, range.end));
        reveal(&self.text[range.start..at]).len()
    }

    pub fn hit(&self, rows: &Rows, row: usize, shown: usize) -> usize {
        let range = self.row(rows, row);
        let text = &self.text[range.clone()];
        let mut used = 0;
        for (i, letter) in text.grapheme_indices(true) {
            let len = reveal(letter).len();
            if shown < used + len.div_ceil(2) {
                return range.start + i;
            }
            used += len;
        }
        rows.hold(row, range.end, text)
    }

    pub fn before(&self, at: usize) -> usize {
        at - self.text[..at].graphemes(true).next_back().map_or(0, str::len)
    }

    pub fn after(&self, at: usize) -> usize {
        at + self.text[at..].graphemes(true).next().map_or(0, str::len)
    }

    pub fn word_before(&self, at: usize) -> usize {
        let mut words = self.text[..at].split_word_bound_indices();
        words.rfind(|(_, word)| !word.trim().is_empty()).map_or(0, |(start, _)| start)
    }

    pub fn word_after(&self, at: usize) -> usize {
        let mut words = self.text[at..].split_word_bound_indices();
        let word = words.find(|(_, word)| !word.trim().is_empty());
        word.map_or(self.text.len(), |(start, word)| at + start + word.len())
    }

    pub fn word_at(&self, at: usize) -> Range<usize> {
        let line = self.line(self.line_of(at));
        let from = self.text.floor_char_boundary(at.saturating_sub(WORD_BYTES)).max(line.start);
        let to = self.text.ceil_char_boundary(at + WORD_BYTES).min(line.end);
        let mut words = self.text[from..to].split_word_bound_indices();
        let word = words.find(|(start, word)| from + start + word.len() > at);
        word.map_or(at..at, |(start, word)| from + start..from + start + word.len())
    }

    pub fn find(&self, query: &str) -> Vec<Range<u32>> {
        let mut found = RegexBuilder::new(&regex::escape(query));
        let Ok(found) = found.case_insensitive(true).build() else { return vec![] };
        found.find_iter(&self.text).map(|m| m.start() as u32..m.end() as u32).collect()
    }

    pub fn follow(&self, new: &Self, spots: &[usize]) -> Vec<usize> {
        let near = |line: usize| {
            (0..=NEAR).flat_map(move |d| [line.checked_sub(d), Some(line + d)]).flatten()
        };
        let key = |line: usize| {
            let line = &self.text[self.line(line)];
            (!line.trim().is_empty() && line.len() <= 1000).then_some(line)
        };
        let keys = spots.iter().flat_map(|at| near(self.line_of(*at)));
        let keys: Vec<_> = keys.filter(|line| *line < self.len()).filter_map(key).collect();
        let (before, now) = (self.only(&keys), new.only(&keys));
        let moved = |at: &usize| {
            let line = self.line_of(*at);
            let same = near(line).filter(|near| *near < self.len()).find_map(|near| {
                let text = key(near)?;
                let found = (*before.get(text)?).and(*now.get(text)?)?;
                Some((found + line).saturating_sub(near))
            });
            let to = new.line(same.unwrap_or(line).min(new.len() - 1));
            new.text.floor_char_boundary((to.start + at - self.start_of(line)).min(to.end))
        };
        spots.iter().map(moved).collect()
    }

    fn only<'a>(&self, keys: &[&'a str]) -> HashMap<&'a str, Option<usize>> {
        let mut found: HashMap<&str, (usize, usize)> = keys.iter().map(|k| (*k, (0, 0))).collect();
        for line in 0..self.len() {
            if let Some((times, at)) = found.get_mut(&self.text[self.line(line)]) {
                (*times, *at) = (*times + 1, line);
            }
        }
        found.into_iter().map(|(key, (times, at))| (key, (times == 1).then_some(at))).collect()
    }
}

impl Rows {
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn row_of(&self, at: usize) -> usize {
        self.starts.partition_point(|start| *start as usize <= at) - 1
    }

    pub fn start_of(&self, row: usize) -> usize {
        self.starts[row.min(self.len() - 1)] as usize
    }

    fn hold(&self, row: usize, end: usize, text: &str) -> usize {
        let wrapped = self.starts.get(row + 1).is_some_and(|next| *next as usize == end);
        let last = text.chars().next_back().filter(|_| wrapped);
        end - last.map_or(0, char::len_utf8)
    }
}

fn cells(c: char) -> usize {
    match c {
        ' '..='~' => 1,
        '\t' => 4,
        '\r' => 1,
        c if is_deceptive(c) && c as u32 > 0xffff => 9,
        c if is_deceptive(c) => 8,
        '\0'..'\u{1100}' | '\u{2010}'..'\u{2600}' => 1,
        _ => 2,
    }
}

pub fn split_lines(path: &str) -> (&str, Option<Lines>) {
    let number = |text: &str| text.trim_start_matches('L').parse().ok().filter(|n| *n > 0);
    let range = |text: &str| -> Option<Lines> {
        let (from, to) = text.split_once('-').unwrap_or((text, text));
        let (from, to): (usize, usize) = (number(from)?, number(to)?);
        Some(from.min(to)..=from.max(to))
    };
    if let Some((file, lines)) = path.rsplit_once(['#', ':'])
        && let Some(lines) = range(lines)
    {
        return match file.rsplit_once(':') {
            Some((file, line)) if range(line).is_some() => (file, range(line)),
            _ => (file, Some(lines)),
        };
    }
    (path, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> Page {
        Page::new(text.into())
    }

    fn rows<'a>(page: &'a Page, rows: &Rows) -> Vec<(Option<usize>, &'a str)> {
        let row = |row| (page.number(rows, row), &page.text[page.row(rows, row)]);
        (0..rows.len()).map(row).collect()
    }

    #[test]
    fn a_fragment_is_counted_in_characters() {
        let page = Page::new("one\nñandú = x\n".into());
        let fragment = |line, from, to| &page.text[page.fragment(line, from, to)];
        assert_eq!(fragment(1, 0, Some(5)), "ñandú");
        assert_eq!(fragment(1, 8, None), "x");
        assert_eq!(fragment(1, 8, Some(99)), "x");
        assert_eq!(fragment(1, 99, None), "");
        assert_eq!(fragment(99, 0, None), "");
    }

    #[test]
    fn every_line_has_its_number_and_long_ones_wrap() {
        let page = page("uno\r\n\n123456789012345678901234\nfin\n");
        let wrapped = page.wrap(23);
        let expected = [
            (Some(1), "uno"),
            (Some(2), ""),
            (Some(3), "12345678901234567890"),
            (None, "1234"),
            (Some(4), "fin"),
            (Some(5), ""),
        ];
        assert_eq!(rows(&page, &wrapped), expected);
        assert_eq!(
            rows(&super::Page::new(String::new()), &Rows { width: 1, starts: vec![0] }),
            [(Some(1), "")]
        );
    }

    #[test]
    fn an_edited_page_is_like_a_new_one() {
        let text = "uno\r\n\n123456789012345678901234\nfin ñ\n";
        let texts = ["", "x", "\n", "a\nb\n", "\r\n", "123456789012345678901234567890"];
        let old = page(text);
        let rows = old.wrap(23);
        let ends = || (0..=text.len()).filter(|at| text.is_char_boundary(*at));
        for from in ends() {
            for to in ends().filter(|to| *to >= from) {
                for new in texts {
                    let edited = old.edited(from..to, new);
                    let mut whole = text.to_owned();
                    whole.replace_range(from..to, new);
                    let fresh = page(&whole);
                    assert_eq!(edited, fresh, "{from}..{to} {new:?}");
                    let wrapped = edited.rewrap(&rows, &old, &(from..to), new.len());
                    assert_eq!(wrapped, fresh.wrap(23), "{from}..{to} {new:?}");
                }
            }
        }
        let long = page(&"x\n".repeat(998));
        let more = long.edited(0..0, "y\n");
        let wrapped = more.rewrap(&long.wrap(23), &long, &(0..0), 2);
        assert_eq!(wrapped, more.wrap(23));
    }

    #[test]
    fn it_writes_like_the_file() {
        assert_eq!((page("a\r\nb\n").line_break(), page("a").line_break()), ("\r\n", "\n"));
        assert_eq!(page("a\n    b\n  c\n   \n").indent(), "  ");
        assert_eq!((page("a\n\tb").indent(), page("a").indent()), ("\t", "    "));
        assert_eq!((page("a\n \t b").margin(6), page("a\n \t b").margin(3)), (" \t ", " "));
    }

    #[test]
    fn hidden_characters_take_their_place_but_keep_their_offset() {
        let page = page("a\u{202e}\tb");
        let wrapped = page.wrap(80);
        let row = page.row(&wrapped, 0);
        assert_eq!(reveal(&page.text[row.clone()]), "a‹U+202E›    b");
        assert_eq!(page.shown_at(&row, 4), 1 + "‹U+202E›".len());
        assert_eq!(page.shown_at(&row, 2), page.shown_at(&row, 1));
        assert_eq!(page.shown_at(&row, 99), page.shown_at(&row, row.end));
        for at in [0, 1, 4, 5, 6] {
            assert_eq!(page.hit(&wrapped, 0, page.shown_at(&row, at)), at);
            assert_eq!(page.at_column(&wrapped, 0, page.column(&wrapped, at)), at);
        }
    }

    #[test]
    fn a_place_in_a_row_never_splits_a_letter() {
        let page = page("e\u{301}👩‍👩‍👧x");
        let rows = page.wrap(200);
        let ends = [0, 3, page.text.len() - 1, page.text.len()];
        for spot in 0..60 {
            assert!(ends.contains(&page.at_column(&rows, 0, spot)), "columna {spot}");
            assert!(ends.contains(&page.hit(&rows, 0, spot)), "posición {spot}");
        }
    }

    #[test]
    fn the_end_of_a_wrapped_row_stays_in_it() {
        let page = page(&"x".repeat(50));
        let wrapped = page.wrap(23);
        assert_eq!(page.at_column(&wrapped, 0, 99), 19);
        assert_eq!(page.hit(&wrapped, 1, 99), 39);
        assert_eq!(page.at_column(&wrapped, 2, 99), 50);
    }

    #[test]
    fn a_single_huge_line_wraps_and_answers_at_once() {
        let page = page(&"{\"clave\":1},".repeat(800_000));
        let wrapped = page.wrap(123);
        assert_eq!((page.len(), wrapped.len()), (1, 80_000));
        assert_eq!(page.word_at(4_800_002).len(), "clave".len());
        assert_eq!(page.find("CLAVE").len(), 800_000);
        assert_eq!(page.after(5_000_000), 5_000_001);
    }

    #[test]
    fn finds_text_as_it_is_written_whatever_its_case() {
        let page = page("Año (a.b) AÑO a+b");
        assert_eq!(page.find("año"), [0..4, 11..15]);
        assert_eq!(page.find("(A.B)")[0], 5..10);
        assert_eq!(page.find("a.b").len(), 1);
    }

    #[test]
    fn words_and_letters_are_walked_whole() {
        let page = page("let año = e\u{301}x;");
        assert_eq!((page.word_after(3), page.word_before(8)), (8, 4));
        assert_eq!(&page.text[page.word_at(5)], "año");
        assert_eq!((page.after(11), page.before(14)), (14, 11));
        assert_eq!((page.before(0), page.after(page.text.len())), (0, page.text.len()));
    }

    #[test]
    fn a_place_follows_its_line_when_the_file_changes() {
        let old = page("a\nb\n}\nfn uno() {\n    x\n}\nz\n");
        let new = page("nuevo\nmás\na\nb\n}\nfn uno() {\n    y\n}\nz\nfin\n");
        let at = |page: &Page, text: &str| page.text.find(text).unwrap();
        let spots = [at(&old, "uno"), at(&old, "x"), 0];
        let moved = old.follow(&new, &spots);
        assert_eq!(moved, [at(&new, "uno"), at(&new, "y"), at(&new, "a\nb")]);
        assert_eq!(old.follow(&page("nada"), &[at(&old, "z")]), [0]);
        assert_eq!(page("=\n=\n=").follow(&page("=\n=\n=\n="), &[4]), [4]);
    }

    #[test]
    fn a_path_can_bring_its_lines() {
        let split = |path| {
            let (file, lines) = split_lines(path);
            (file, lines.map(Lines::into_inner))
        };
        assert_eq!(split("src/a.rs"), ("src/a.rs", None));
        assert_eq!(split("src/a.rs:12"), ("src/a.rs", Some((12, 12))));
        assert_eq!(split("src/a.rs:12:5"), ("src/a.rs", Some((12, 12))));
        assert_eq!(split("src/a.rs:20-12"), ("src/a.rs", Some((12, 20))));
        assert_eq!(split("a.md#L3-L7"), ("a.md", Some((3, 7))));
        assert_eq!(split("a#b:0"), ("a#b:0", None));
    }
}
