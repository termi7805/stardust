use std::ops::Range;

use crate::{
    edits::{Caret, Change},
    page::Page,
    syntax::Remark,
};

type Patch = (Range<usize>, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
}

fn chosen(page: &Page, caret: Caret) -> Range<usize> {
    let (start, end) = (caret.anchor.min(caret.head), caret.anchor.max(caret.head));
    let (first, last) = (page.line_of(start), page.line_of(end));
    let stops_before = last > first && page.start_of(last) == end;
    first..last + !stops_before as usize
}

pub fn is_many(page: &Page, caret: Caret) -> bool {
    chosen(page, caret).len() > 1
}

fn weave(page: &Page, caret: Caret, patches: Vec<Patch>) -> Option<Change> {
    let range = patches.first()?.0.start..patches.last()?.0.end;
    let (mut text, mut at) = (String::new(), range.start);
    for (gone, new) in &patches {
        text.push_str(&page.text[at..gone.start]);
        text.push_str(new);
        at = gone.end;
    }
    let single = caret.anchor == caret.head;
    let moved = |spot: usize| {
        let mut to = spot;
        for (ix, (gone, new)) in patches.iter().enumerate() {
            if gone.start < spot || (gone.start == spot && single && ix == 0) {
                to = to + new.len() - (gone.end.min(spot) - gone.start);
            }
        }
        to
    };
    let caret = Caret { anchor: moved(caret.anchor), head: moved(caret.head) };
    Some(Change { range, text, caret })
}

fn margin(page: &Page, line: usize) -> &str {
    page.margin(page.line(line).end)
}

fn is_blank(page: &Page, line: usize) -> bool {
    page.text[page.line(line)].trim().is_empty()
}

pub fn first(page: &Page, caret: Caret) -> usize {
    let lines = chosen(page, caret);
    lines.clone().find(|line| !is_blank(page, *line)).unwrap_or(lines.start)
}

pub fn comment(page: &Page, caret: Caret, remark: Remark) -> Option<Change> {
    let all = chosen(page, caret);
    let full: Vec<_> = all.clone().filter(|line| !is_blank(page, *line)).collect();
    let lines = if full.is_empty() { all.collect() } else { full };
    let patches = match remark {
        Remark::Line(mark) => by_line(page, &lines, mark),
        Remark::Block(open, close) => by_block(page, &lines, open, close)?,
    };
    weave(page, caret, patches)
}

fn by_line(page: &Page, lines: &[usize], mark: &str) -> Vec<Patch> {
    let start = |line: usize| page.start_of(line) + margin(page, line).len();
    let marked = |line: &usize| page.text[start(*line)..].starts_with(mark);
    if lines.iter().all(marked) {
        return lines.iter().map(|line| (lead(page, start(*line), mark), String::new())).collect();
    }
    let margins = lines.iter().map(|line| margin(page, *line));
    let shared = margins.reduce(|a, b| {
        let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        &a[..same]
    });
    let column = shared.map_or(0, str::len);
    let put = |line: &usize| {
        let at = page.start_of(*line) + column;
        (at..at, format!("{mark} "))
    };
    lines.iter().map(put).collect()
}

fn lead(page: &Page, at: usize, mark: &str) -> Range<usize> {
    let after = at + mark.len();
    at..after + page.text[after..].starts_with(' ') as usize
}

fn trail(page: &Page, from: usize, end: usize, mark: &str) -> Range<usize> {
    let at = end - mark.len();
    at - page.text[from..at].ends_with(' ') as usize..end
}

fn by_block(page: &Page, lines: &[usize], open: &str, close: &str) -> Option<Vec<Patch>> {
    let body = |first: usize, last: usize| {
        let start = page.start_of(first) + margin(page, first).len();
        let end = page.line(last).end;
        start..start + page.text[start..end].trim_end().len()
    };
    let is_whole = |part: &Range<usize>| {
        let inner = page.text[part.clone()].strip_prefix(open);
        let inner = inner.and_then(|text| text.strip_suffix(close));
        inner.is_some_and(|inner| !inner.contains(close) && !inner.contains(open))
    };
    let strip = |part: &Range<usize>| {
        let lead = lead(page, part.start, open);
        let trail = trail(page, lead.end, part.end, close);
        [(lead, String::new()), (trail, String::new())]
    };
    let whole = body(*lines.first()?, *lines.last()?);
    if is_whole(&whole) {
        return Some(strip(&whole).into());
    }
    let each: Vec<_> = lines.iter().map(|line| body(*line, *line)).collect();
    if each.iter().all(is_whole) {
        return Some(each.iter().flat_map(strip).collect());
    }
    let text = &page.text[whole.clone()];
    let clean = !text.contains(open) && !text.contains(close);
    clean.then(|| {
        vec![
            (whole.start..whole.start, format!("{open} ")),
            (whole.end..whole.end, format!(" {close}")),
        ]
    })
}

pub fn indent(page: &Page, caret: Caret) -> Option<Change> {
    let lines = chosen(page, caret).filter(|line| !is_blank(page, *line));
    let put = |line| {
        let at = page.start_of(line);
        (at..at, page.indent().to_owned())
    };
    weave(page, caret, lines.map(put).collect())
}

pub fn outdent(page: &Page, caret: Caret) -> Option<Change> {
    let level = match page.indent() {
        "\t" => 4,
        spaces => spaces.len(),
    };
    let cut = |line| {
        let margin = margin(page, line);
        let spaces = margin.bytes().take(level).take_while(|b| *b == b' ').count();
        let tab = margin[spaces..].starts_with('\t') && spaces < level;
        let start = page.start_of(line);
        let len = spaces + tab as usize;
        (len > 0).then(|| (start..start + len, String::new()))
    };
    weave(page, caret, chosen(page, caret).filter_map(cut).collect())
}

pub fn shift(page: &Page, caret: Caret, way: Way) -> Option<Change> {
    let lines = chosen(page, caret);
    let last = page.len() - 1;
    let ends_empty = page.line(last).is_empty();
    let pair = match way {
        Way::Up => lines.start.checked_sub(1)?..lines.end,
        Way::Down => lines.start..lines.end + 1,
    };
    if pair.end > page.len() || (ends_empty && pair.end == page.len()) {
        return None;
    }
    let whole = |lines: &Range<usize>| page.start_of(lines.start)..page.line(lines.end - 1).end;
    let split = if way == Way::Up { lines.start } else { lines.end };
    let (above, below) = (whole(&(pair.start..split)), whole(&(split..pair.end)));
    let gap = &page.text[above.end..below.start];
    let text = format!("{}{gap}{}", &page.text[below.clone()], &page.text[above.clone()]);
    let range = above.start..below.end;
    let end = page.text.len();
    let moved = |at: usize| match way {
        Way::Up => at - (below.start - above.start),
        Way::Down => (at + below.len() + gap.len()).min(end),
    };
    let caret = Caret { anchor: moved(caret.anchor), head: moved(caret.head) };
    Some(Change { range, text, caret })
}

pub fn duplicate(page: &Page, caret: Caret, way: Way) -> Option<Change> {
    let lines = chosen(page, caret);
    let (start, end) = (page.start_of(lines.start), page.line(lines.end - 1).end);
    let text = format!("{}{}", page.line_break(), &page.text[start..end]);
    let far = page.text.len() + text.len();
    let moved = |at: usize| match way {
        Way::Up => at,
        Way::Down => (at + text.len()).min(far),
    };
    let caret = Caret { anchor: moved(caret.anchor), head: moved(caret.head) };
    Some(Change { range: end..end, text, caret })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLASHES: Remark = Remark::Line("//");
    const STARS: Remark = Remark::Block("/*", "*/");

    fn read(marked: &str) -> (Page, Caret) {
        let anchor = marked.find('<').or(marked.find('|')).unwrap();
        let text = marked.replacen(['<', '|'], "", 1);
        let head = text.find('>').unwrap_or(anchor);
        (Page::new(text.replacen('>', "", 1)), Caret { anchor, head })
    }

    fn shown(page: &Page, change: Option<Change>) -> Option<String> {
        let Change { range, text, caret: Caret { anchor, head } } = change?;
        let mut text = page.edited(range, &text).text;
        if anchor == head {
            text.insert(head, '|');
        } else {
            text.insert(head, '>');
            text.insert(anchor, '<');
        }
        Some(text)
    }

    fn done(marked: &str, run: impl Fn(&Page, Caret) -> Option<Change>) -> Option<String> {
        let (page, caret) = read(marked);
        shown(&page, run(&page, caret))
    }

    fn turned(marked: &str, remark: Remark) -> Option<String> {
        done(marked, |page, caret| comment(page, caret, remark))
    }

    fn there_and_back(from: &str, to: &str, remark: Remark) {
        assert_eq!(turned(from, remark).as_deref(), Some(to));
        assert_eq!(turned(to, remark).as_deref(), Some(from));
    }

    #[test]
    fn commenting_twice_leaves_the_lines_as_they_were() {
        there_and_back("a\n  b|c\nd", "a\n  // b|c\nd", SLASHES);
        there_and_back("<  a\n\n    b\n>c", "<  // a\n\n  //   b\n>c", SLASHES);
        there_and_back("\tx<a\r\n\t\tb>\r\nc", "\t// x<a\r\n\t// \tb>\r\nc", SLASHES);
        there_and_back("|", "// |", SLASHES);
    }

    #[test]
    fn a_partly_commented_selection_is_commented_whole() {
        assert_eq!(turned("<// a\nb>", SLASHES).as_deref(), Some("<// // a\n// b>"));
        assert_eq!(turned("<//a\n//b>", SLASHES).as_deref(), Some("<a\nb>"));
    }

    #[test]
    fn without_a_line_comment_the_block_one_is_used() {
        there_and_back("a {\n  b|: c;\n}", "a {\n  /* b|: c; */\n}", STARS);
        there_and_back("<a\r\n\tb>\r\n", "</* a\r\n\tb> */\r\n", STARS);
        assert_eq!(turned("|", STARS).as_deref(), Some("/* | */"));
        assert_eq!(turned("</* a */\n/* b */>", STARS).as_deref(), Some("<a\nb>"));
        assert_eq!(turned("</* a */\nb>", STARS), None, "se rompería el comentario de dentro");
        assert_eq!(turned("/|**/", STARS).as_deref(), Some("|"));
    }

    #[test]
    fn a_level_of_indentation_is_added_and_removed() {
        assert_eq!(done("  a\n<  b\n\n    c\n>d", indent).as_deref(), {
            Some("  a\n<    b\n\n      c\n>d")
        });
        assert_eq!(done("  a\n<    b\n c\n>d", outdent).as_deref(), Some("  a\n<  b\nc\n>d"));
        assert_eq!(done("\t\ta|\r\n", outdent).as_deref(), Some("\ta|\r\n"));
        assert_eq!(done("\ta\n    b|", outdent).as_deref(), Some("\ta\nb|"));
        assert_eq!(done("  |  a", outdent).as_deref(), Some("|a"), "el nivel es de cuatro");
        assert_eq!(done("a|", outdent), None);
    }

    #[test]
    fn lines_move_with_their_selection_and_stop_at_the_ends() {
        let up = |page: &Page, caret| shift(page, caret, Way::Up);
        let down = |page: &Page, caret| shift(page, caret, Way::Down);
        assert_eq!(done("a\nb|b\nc", up).as_deref(), Some("b|b\na\nc"));
        assert_eq!(done("a\nb|b\nc", down).as_deref(), Some("a\nc\nb|b"));
        assert_eq!(done("a\r\n<b\r\nc>\r\nd", down).as_deref(), Some("a\r\nd\r\n<b\r\nc>"));
        assert_eq!(done("<a\n>b\nc\n", down).as_deref(), Some("b\n<a\n>c\n"));
        assert_eq!(done("<a\n>b", down).as_deref(), Some("b\n<a>"));
        assert_eq!((done("a|\nb", up), done("a\nb|", down)), (None, None));
        assert_eq!((done("a|\n", down), done("a\n|", up)), (None, None), "el salto final se queda");
    }

    #[test]
    fn a_copy_goes_above_or_below() {
        let up = |page: &Page, caret| duplicate(page, caret, Way::Up);
        let down = |page: &Page, caret| duplicate(page, caret, Way::Down);
        assert_eq!(done("a|b\nc", down).as_deref(), Some("ab\na|b\nc"));
        assert_eq!(done("a|b\nc", up).as_deref(), Some("a|b\nab\nc"));
        assert_eq!(done("<a\r\nb\r\n>c", down).as_deref(), Some("a\r\nb\r\n<a\r\nb\r\n>c"));
        assert_eq!(done("x\ny|", down).as_deref(), Some("x\ny\ny|"));
    }

    #[test]
    fn what_was_selected_backwards_stays_that_way() {
        let page = Page::new("a\nb\nc".into());
        let change = shift(&page, Caret { anchor: 3, head: 2 }, Way::Up).unwrap();
        assert_eq!(change.caret, Caret { anchor: 1, head: 0 });
    }
}
