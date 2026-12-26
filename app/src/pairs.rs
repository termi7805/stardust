use std::ops::Range;

use crate::{
    edits::{Caret, Change},
    page::Page,
    syntax::{Here, Spans, Tint},
};

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
const QUOTES: [char; 3] = ['"', '\'', '`'];
const STEP: usize = 250;
const REACH: usize = 2000;
const REACH_BYTES: usize = 256 * 1024;

pub enum Typed {
    Pair(Change),
    Around(Change),
    Over(usize),
}

fn only(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn closer(open: char) -> Option<char> {
    let bracket = BRACKETS.iter().find(|(own, _)| *own == open).map(|(_, close)| *close);
    bracket.or(QUOTES.contains(&open).then_some(open))
}

pub fn matters(text: &str) -> bool {
    let is_closer = |c| BRACKETS.iter().any(|(_, close)| *close == c);
    only(text).is_some_and(|c| closer(c).is_some() || is_closer(c))
}

fn around(page: &Page, at: usize) -> (Option<char>, Option<char>) {
    (page.text[..at].chars().next_back(), page.text[at..].chars().next())
}

pub fn typed(
    page: &Page,
    caret: Caret,
    text: &str,
    closers: &[usize],
    here: impl FnOnce() -> Here,
) -> Option<Typed> {
    let c = only(text)?;
    let close = closer(c);
    let (start, end) = (caret.anchor.min(caret.head), caret.anchor.max(caret.head));
    if start < end {
        let text = format!("{c}{}{}", &page.text[start..end], close?);
        let caret = Caret { anchor: caret.anchor + 1, head: caret.head + 1 };
        return Some(Typed::Around(Change { range: start..end, text, caret }));
    }
    let (before, after) = around(page, end);
    let quote = QUOTES.contains(&c);
    if after == Some(c) && closers.contains(&end) {
        let slashes = page.text[..end].bytes().rev().take_while(|b| *b == b'\\').count();
        return (!quote || slashes % 2 == 0).then_some(Typed::Over(end + 1));
    }
    let close = close?;
    let free = |c: char| c.is_whitespace() || ")]}>;:,.".contains(c);
    if !after.is_none_or(|after| free(after) || closers.contains(&end)) {
        return None;
    }
    if quote {
        let here = here();
        let line = &page.text[page.start_of(page.line_of(end))..end];
        let word = line.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        let glued = word.len() < line.len() && !here.takes_prefix(&line[word.len()..]);
        if here.inside || !here.has_quote(c) || glued || before == Some(c) || before == Some('\\') {
            return None;
        }
    }
    let caret = Caret { anchor: end + 1, head: end + 1 };
    Some(Typed::Pair(Change { range: end..end, text: format!("{c}{close}"), caret }))
}

pub fn emptied(page: &Page, at: usize, closers: &[usize]) -> Option<Range<usize>> {
    let (Some(before), Some(after)) = around(page, at) else { return None };
    let paired = closer(before) == Some(after);
    let sure = !QUOTES.contains(&before) || closers.contains(&at);
    (paired && sure).then(|| at - 1..at + 1)
}

pub fn opened(page: &Page, at: usize) -> Option<Change> {
    let (Some(before), Some(after)) = around(page, at) else { return None };
    if !BRACKETS.contains(&(before, after)) {
        return None;
    }
    let (line, margin) = (page.line_break(), page.margin(at));
    let first = format!("{line}{margin}{}", page.indent());
    let caret = Caret { anchor: at + first.len(), head: at + first.len() };
    Some(Change { range: at..at, text: format!("{first}{line}{margin}"), caret })
}

pub fn matching(
    page: &Page,
    at: usize,
    paint: impl Fn(Range<usize>) -> Vec<Spans>,
) -> Option<[usize; 2]> {
    let (before, after) = around(page, at);
    let find = |c: Option<char>| {
        let c = c?;
        BRACKETS.iter().find(|(open, close)| [*open, *close].contains(&c)).map(|pair| (c, *pair))
    };
    let (spot, (own, (open, close))) =
        find(before).map(|found| (at - 1, found)).or(find(after).map(|found| (at, found)))?;
    let line = page.line_of(spot);
    let forward = own == open;
    let brackets = |lines: Range<usize>| {
        let mut found = vec![];
        for (line, spans) in lines.clone().zip(paint(lines)) {
            let range = page.line(line);
            let mut quiet = spans
                .iter()
                .filter(|(_, tint)| matches!(tint, Tint::String | Tint::Comment))
                .map(|(range, _)| range)
                .peekable();
            for (ix, b) in page.text[range.clone()].bytes().enumerate() {
                if b != open as u8 && b != close as u8 {
                    continue;
                }
                while quiet.peek().is_some_and(|quiet| quiet.end as usize <= ix) {
                    quiet.next();
                }
                if quiet.peek().is_none_or(|quiet| ix < quiet.start as usize) {
                    found.push((range.start + ix, b == own as u8));
                }
            }
        }
        found
    };
    if !brackets(line..line + 1).iter().any(|(found, _)| *found == spot) {
        return None;
    }
    let (mut depth, mut seen, mut bytes) = (0, 0, 0);
    while seen < REACH && bytes < REACH_BYTES {
        let lines = match forward {
            true => (line + seen).min(page.len())..(line + seen + STEP).min(page.len()),
            false => (line + 1).saturating_sub(seen + STEP)..(line + 1).saturating_sub(seen),
        };
        if lines.is_empty() {
            return None;
        }
        bytes += page.line(lines.end - 1).end - page.start_of(lines.start);
        let mut found = brackets(lines);
        if !forward {
            found.reverse();
        }
        for (at, same) in found {
            if if forward { at < spot } else { at > spot } {
                continue;
            }
            depth += if same { 1 } else { -1 };
            if depth == 0 {
                return Some([spot, at]);
            }
        }
        seen += STEP;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use super::*;
    use crate::ink::{Code, Ink};

    struct Paper {
        page: Page,
        caret: Caret,
        closers: Vec<usize>,
        name: &'static str,
    }

    impl Paper {
        fn new(name: &'static str, marked: &str) -> Self {
            let anchor = marked.find('|').unwrap();
            let text = marked.replacen('|', "", 1);
            let head = text.find('|').unwrap_or(anchor);
            let page = Page::new(text.replacen('|', "", 1));
            Self { page, caret: Caret { anchor, head }, closers: vec![], name }
        }

        fn ink(&self) -> Option<Ink<Code>> {
            let page = Arc::new(Page::new(self.page.text.clone()));
            Code::of(&page, Path::new(self.name)).map(Ink::new)
        }

        fn put(&mut self, change: Change) {
            let added = change.text.len();
            let range = change.range;
            self.closers.retain(|at| *at >= range.end);
            self.closers.iter_mut().for_each(|at| *at = *at - range.len() + added);
            self.page = self.page.edited(range, &change.text);
            self.caret = change.caret;
        }

        fn write(mut self, text: &str) -> Self {
            for c in text.chars() {
                let c = c.to_string();
                let ink = self.ink();
                let here = || ink.map_or_else(Here::plain, |ink| ink.here(self.caret.head));
                let typed = matters(&c)
                    .then(|| typed(&self.page, self.caret, &c, &self.closers, here))
                    .flatten();
                match typed {
                    Some(Typed::Pair(change)) => {
                        let at = change.caret.head;
                        self.put(change);
                        self.closers.push(at);
                    }
                    Some(Typed::Around(change)) => self.put(change),
                    Some(Typed::Over(at)) => self.caret = Caret { anchor: at, head: at },
                    None => {
                        let range = self.caret.anchor..self.caret.head;
                        let at = range.start + c.len();
                        self.put(Change { range, text: c, caret: Caret { anchor: at, head: at } });
                    }
                }
            }
            self
        }

        fn shown(&self) -> String {
            let mut text = self.page.text.clone();
            text.insert(self.caret.head, '|');
            if self.caret.anchor != self.caret.head {
                text.insert(self.caret.anchor, '|');
            }
            text
        }
    }

    fn after(name: &'static str, marked: &str, text: &str) -> String {
        Paper::new(name, marked).write(text).shown()
    }

    #[test]
    fn a_pair_closes_itself_and_the_close_can_be_typed() {
        assert_eq!(after("a.rs", "|", "f("), "f(|)");
        assert_eq!(after("a.rs", "|", "f(g[1], \"a\")"), "f(g[1], \"a\")|");
        assert_eq!(after("a.txt", "|", "a (b) {c}"), "a (b) {c}|");
        assert_eq!(after("a.rs", "(a|)", ")"), "(a)|)", "el cierre que ya estaba no se pisa");
        assert_eq!(after("a.rs", "|foo", "("), "(|foo");
    }

    #[test]
    fn quotes_close_only_where_the_language_has_them() {
        assert_eq!(after("a.js", "|", "f('"), "f('|')");
        assert_eq!(after("a.js", "|", "'a\\'b'"), "'a\\'b'|");
        assert_eq!(after("a.py", "|", "f\"a\""), "f\"a\"|");
        assert_eq!(after("a.py", "|", "f\""), "f\"|\"");
        assert_eq!(after("a.py", "|", "\"\"\""), "\"\"\"|");
        assert_eq!(after("a.js", "don|", "'t"), "don't|");
        assert_eq!(after("a.js", "// |", "'\""), "// '\"|");
        assert_eq!(after("a.js", "/*\n|\n*/", "\""), "/*\n\"|\n*/");
        assert_eq!(after("a.js", "\"a |", "'\""), "\"a '\"|", "cierra la cadena a mano");
        assert_eq!(after("a.rs", "&|", "'a"), "&'a|", "una vida de Rust");
        for plain in ["a.txt", "a.md"] {
            assert_eq!(after(plain, "|", "\"a' `"), "\"a' `|");
        }
        assert_eq!(after("a.md", "```js\n|\n```", "\""), "```js\n\"|\"\n```");
    }

    #[test]
    fn a_selection_is_wrapped_and_stays_selected() {
        assert_eq!(after("a.rs", "a |b c| d", "(["), "a ([|b c|]) d");
        assert_eq!(after("a.md", "|b|", "`"), "`|b|`");
        assert_eq!(after("a.rs", "a |b| c", ")"), "a )| c");
    }

    #[test]
    fn an_empty_pair_goes_away_together() {
        let gone = |marked: &str, closers: &[usize]| {
            let paper = Paper::new("a.rs", marked);
            emptied(&paper.page, paper.caret.head, closers)
        };
        assert_eq!(gone("a(|)", &[]), Some(1..3));
        assert_eq!(gone("a\"|\"", &[2]), Some(1..3));
        assert_eq!(gone("a\"|\"", &[]), None);
        assert_eq!((gone("(|]", &[]), gone("|", &[]), gone("(|", &[])), (None, None, None));
    }

    #[test]
    fn a_line_break_inside_a_pair_leaves_the_close_below() {
        let mut paper = Paper::new("a.rs", "\tf {|}\r\n");
        let change = opened(&paper.page, paper.caret.head).unwrap();
        paper.put(change);
        assert_eq!(paper.shown(), "\tf {\r\n\t\t|\r\n\t}\r\n");
        assert!(opened(&Page::new("(a)".into()), 2).is_none());
    }

    fn pair(name: &'static str, marked: &str) -> Option<[usize; 2]> {
        let paper = Paper::new(name, marked);
        let ink = paper.ink();
        matching(&paper.page, paper.caret.head, |lines| match &ink {
            Some(ink) => ink.paint(lines),
            None => vec![vec![]; lines.len()],
        })
    }

    #[test]
    fn the_matching_bracket_skips_strings_and_comments() {
        assert_eq!(pair("a.rs", "f|(\")\", /* ) */ (1))"), Some([1, 18]));
        assert_eq!(pair("a.rs", "f(\"(\", (1))|"), Some([10, 1]));
        assert_eq!(pair("a.rs", "a {\n  b[0]\n}|"), Some([11, 2]));
        assert_eq!(pair("a.txt", "(a \")|"), Some([4, 0]));
        assert_eq!((pair("a.rs", "\"(|)\""), pair("a.rs", "(|]"), pair("a.rs", "a|")), {
            (None, None, None)
        });
    }

    #[test]
    fn the_matching_bracket_can_be_far_but_not_endless() {
        let near = format!("{{|\n{}}}", "a();\n".repeat(REACH - 100));
        assert_eq!(pair("a.js", &near), Some([0, near.len() - 2]));
        let far = format!("{{|\n{}}}", "a();\n".repeat(REACH + STEP));
        assert_eq!(pair("a.js", &far), None);
        let back = format!("{{\n{}}}|", "a();\n".repeat(REACH - 100));
        assert_eq!(pair("a.js", &back), Some([back.len() - 2, 0]));
    }
}
