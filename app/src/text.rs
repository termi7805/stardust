use std::{
    fmt::{self, Debug, Display, Formatter, Write},
    ops::Range,
    sync::Arc,
};

use stardust_core::{Failure, Notice, is_deceptive};
use stardust_texts::t;

pub const LINE_CHARS: usize = 400;
pub const BLOCK_CHARS: usize = 8000;

#[derive(Clone)]
pub struct Live(Arc<dyn Fn() -> String + Send + Sync>);

impl Live {
    pub fn new(text: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self(Arc::new(text))
    }
}

impl From<Failure> for Live {
    fn from(failure: Failure) -> Self {
        Self::new(move || clean(&worded(&failure), LINE_CHARS))
    }
}

impl From<String> for Live {
    fn from(text: String) -> Self {
        Self::new(move || text.clone())
    }
}

impl From<&str> for Live {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Display for Live {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&(self.0)())
    }
}

impl Debug for Live {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Debug::fmt(&(self.0)(), f)
    }
}

impl PartialEq for Live {
    fn eq(&self, other: &Self) -> bool {
        (self.0)() == (other.0)()
    }
}

impl Eq for Live {}

macro_rules! live {
    ($($text:tt)+) => {
        $crate::text::Live::new(move || String::from(stardust_texts::t!($($text)+)))
    };
}
pub(crate) use live;

fn worded(failure: &Failure) -> String {
    match failure.signed_out() {
        Some(tool) => t!(sign_in.ask, tool = tool.label()),
        None => stardust_texts::failure(failure),
    }
}

pub fn explain(failure: &Failure) -> String {
    clean_block(&worded(failure), BLOCK_CHARS)
}

pub fn told(notice: &Notice) -> String {
    clean(&stardust_texts::notice(notice), LINE_CHARS)
}

pub fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().to_owned()
}

pub fn clean(s: &str, max: usize) -> String {
    let mut out = reveal(&strip_ansi(s.trim_end_matches(['\r', '\n'])));
    if let Some((cut, _)) = out.char_indices().nth(max) {
        let rest = out[cut..].chars().count();
        out.truncate(cut);
        write!(out, "… [+{rest}]").unwrap();
    }
    out
}

pub fn clean_block(s: &str, max: usize) -> String {
    let end = s.char_indices().nth(max).map_or(s.len(), |(i, _)| i);
    let mut out = s[..end].lines().map(|l| clean(l, max)).collect::<Vec<_>>().join("\n");
    if end < s.len() {
        write!(out, "\n… [+{}]", s[end..].chars().count()).unwrap();
    }
    out
}

pub fn reveal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            c if is_deceptive(c) => write!(out, "‹U+{:04X}›", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let intro = match c {
            '\u{1b}' => match chars.next() {
                Some(c) => c,
                None => break,
            },
            '\u{9b}' => '[',
            c => {
                out.push(c);
                continue;
            }
        };
        match intro {
            '[' => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            ']' | 'P' | 'X' | '^' | '_' => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || c == '\u{9c}' || (c == '\u{1b}' && chars.next().is_some()) {
                        break;
                    }
                }
            }
            '(' | ')' | '#' | '%' => _ = chars.next(),
            _ => {}
        }
    }
    out
}

pub fn wrap(line: &str, cols: usize) -> Vec<Range<usize>> {
    let mut rows = vec![];
    let (mut start, mut width) = (0, 0);
    for (i, c) in line.char_indices() {
        let w = if c.is_ascii() { 1 } else { 2 };
        if width + w > cols && i > start {
            rows.push(start..i);
            (start, width) = (i, 0);
        }
        width += w;
    }
    rows.push(start..line.len());
    rows
}

pub fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0 => format!("{ms} ms"),
        1..60 => format!("{s}.{} s", ms % 1000 / 100),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

pub fn ago(at: u64) -> String {
    match now_ms().saturating_sub(at) / 60_000 {
        0 => t!(time.now).into(),
        m @ 1..60 => t!(time.minutes, n = m),
        m @ 60..1440 => t!(time.hours, n = m / 60),
        m => t!(time.days, n = m / 1440),
    }
}

pub fn gigabytes(mb: u64) -> String {
    format!("{:.1} GB", mb as f64 / 1024.)
}

pub fn clock(ms: u64) -> String {
    jiff::Timestamp::from_millisecond(ms as i64)
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M:%S").to_string())
        .unwrap_or_default()
}

pub fn now_ms() -> u64 {
    std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64)
}

pub fn short_commit(commit: &str) -> &str {
    commit.get(..10).unwrap_or(commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_reveals_the_rest() {
        assert_eq!(clean("\u{1b}[31mrojo\u{1b}[0m\r\n", 99), "rojo");
        assert_eq!(clean("\u{1b}]8;;http://x\u{7}enlace\u{1b}]8;;\u{1b}\\!", 99), "enlace!");
        assert_eq!(clean("\u{9b}2Jx\u{1b}(By\u{1b}", 99), "xy");
        assert_eq!(clean("10%\r20%\u{8}", 99), "10%‹U+000D›20%‹U+0008›");
        assert_eq!(clean("a\tb", 99), "a    b");
    }

    #[test]
    fn bidi_and_invisibles_are_visible() {
        assert_eq!(reveal("/*\u{202e} } \u{2066}if"), "/*‹U+202E› } ‹U+2066›if");
        assert_eq!(reveal("pass\u{200b}word\u{e0041}"), "pass‹U+200B›word‹U+E0041›");
        assert_eq!(
            reveal("eval(\"\u{fe01}\u{e0101}\u{3164}\")"),
            "eval(\"‹U+FE01›‹U+E0101›‹U+3164›\")"
        );
        assert_eq!(reveal("\u{1b}[8moculto"), "‹U+001B›[8moculto");
        assert_eq!(reveal("ñandú 日本 ✓"), "ñandú 日本 ✓");
    }

    #[test]
    fn length_is_bounded() {
        assert_eq!(clean("ñññññ", 2), "ññ… [+3]");
        assert_eq!(clean_block("ab\ncd", 99), "ab\ncd");
        assert_eq!(clean_block("abcdef", 3), "abc\n… [+3]");
    }

    #[test]
    fn wrapping_never_loses_text() {
        let line = "let x = 1;                    malo(); // 日本";
        let rows = wrap(line, 8);
        assert_eq!(rows.iter().map(|r| &line[r.clone()]).collect::<String>(), line);
        assert!(rows.iter().all(|r| line[r.clone()].chars().count() <= 8));
        assert_eq!(wrap("", 8).len(), 1, "una línea vacía también ocupa una fila");
    }

    #[test]
    fn formats() {
        assert_eq!([count(950), count(48_200), count(3_100_000)], ["950", "48.2k", "3.10M"]);
        assert_eq!(
            [duration(85), duration(21_400), duration(125_000), duration(7_320_000)],
            ["85 ms", "21.4 s", "2m 05s", "2h 02m"]
        );
    }
}
