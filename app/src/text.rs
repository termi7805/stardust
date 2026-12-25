use std::{
    fmt::{self, Debug, Display, Formatter, Write},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};

use stardust_core::{Backend, Failure, Notice, is_deceptive};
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

pub fn effort_label(effort: &str) -> String {
    match effort {
        "none" => t!(effort.none),
        "minimal" => t!(effort.minimal),
        "low" => t!(effort.low),
        "medium" => t!(effort.medium),
        "high" => t!(effort.high),
        "xhigh" => t!(effort.xhigh),
        "max" => t!(effort.max),
        "ultra" => t!(effort.ultra),
        "persistent" => t!(effort.persistent),
        other => return clean(other, 20),
    }
    .to_owned()
}

pub fn split_model(backend: Backend, model: &str) -> (&str, Option<&str>) {
    let levels = ["none", "low", "medium", "high", "xhigh", "max"];
    match model.rsplit_once('-') {
        Some((name, level)) if backend == Backend::Antigravity && levels.contains(&level) => {
            (name, Some(level))
        }
        _ => (model, None),
    }
}

pub fn model_label(name: &str) -> String {
    let plain = name.rsplit('/').next().unwrap_or(name);
    let plain = plain.split(['[', '@', '#']).next().unwrap_or(plain);
    let plain = plain.strip_prefix("claude-").unwrap_or(plain);
    let digits = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
    let mut label = String::new();
    let mut after_digits = false;
    for word in plain.split('-').filter(|word| !(digits(word) && word.len() >= 6)) {
        let number = digits(word);
        if !label.is_empty() {
            label.push(if number && after_digits { '.' } else { ' ' });
        }
        after_digits = number;
        let mut letters = word.chars();
        match (word, letters.next()) {
            ("gpt", _) => label.push_str("GPT"),
            (_, Some(first)) => label.extend(first.to_uppercase().chain(letters)),
            _ => {}
        }
    }
    clean(if label.is_empty() { name } else { &label }, 80)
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

pub fn left(seconds: u64) -> Option<String> {
    let minutes = seconds.div_ceil(60);
    Some(match minutes {
        0 => return None,
        1..60 => t!(usage.minutes, n = minutes),
        60..1440 => t!(usage.hours, h = minutes / 60, m = minutes % 60),
        _ => t!(usage.days, d = minutes / 1440, h = minutes % 1440 / 60),
    })
}

pub fn period(minutes: Option<u32>) -> String {
    const HOUR: u32 = 60;
    const DAY: u32 = 24 * HOUR;
    let Some(minutes) = minutes else { return t!(usage.limit).into() };
    let near = |other: u32| minutes.abs_diff(other) <= other / 20;
    match minutes {
        _ if near(7 * DAY) => t!(usage.week).into(),
        _ if near(30 * DAY) => t!(usage.month).into(),
        _ if near(DAY) => t!(usage.day).into(),
        m if m >= DAY => t!(usage.span_days, n = (m + DAY / 2) / DAY),
        m if m >= HOUR => t!(usage.span_hours, n = (m + HOUR / 2) / HOUR),
        m => t!(usage.span_minutes, n = m),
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

#[cfg(unix)]
pub fn raw_path(bytes: Vec<u8>) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into()
}

#[cfg(not(unix))]
pub fn raw_path(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

pub fn unescaped(path: &str) -> PathBuf {
    let (mut out, mut rest) = (vec![], path.as_bytes());
    while let [first, tail @ ..] = rest {
        let code = tail.get(..2).filter(|code| *first == b'%' && code.is_ascii());
        let code = code.and_then(|code| u8::from_str_radix(str::from_utf8(code).ok()?, 16).ok());
        out.push(code.filter(|code| *code != 0).unwrap_or(*first));
        rest = if code.is_some_and(|code| code != 0) { &tail[2..] } else { tail };
    }
    raw_path(out)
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

    #[test]
    fn models_are_shown_with_a_readable_name() {
        for (name, label) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("claude-opus-5-6[1m]", "Opus 5.6"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("opus", "Opus"),
            ("gemini-4-neon", "Gemini 4 Neon"),
            ("gpt-6.3-astra", "GPT 6.3 Astra"),
            ("openai/gpt-7", "GPT 7"),
            ("---", "---"),
        ] {
            assert_eq!(model_label(name), label);
        }
        let split = |backend, name| split_model(backend, name);
        assert_eq!(
            split(Backend::Antigravity, "gemini-4-neon-high"),
            ("gemini-4-neon", Some("high"))
        );
        assert_eq!(split(Backend::Codex, "gpt-5.1-codex-max"), ("gpt-5.1-codex-max", None));
    }

    #[test]
    fn limits_say_their_period_and_what_is_left() {
        let spans = [(299, "5 horas"), (10_080, "Semana"), (43_200, "Mes"), (1440, "Día")];
        for (minutes, name) in spans {
            assert_eq!(period(Some(minutes)), name);
        }
        assert_eq!((period(Some(120)), period(None)), ("2 horas".into(), "Límite".into()));
        assert_eq!(left(0), None);
        assert_eq!(left(12_000).as_deref(), Some("3 h 20 min"));
        assert_eq!(left(187_200).as_deref(), Some("2 d 4 h"));
    }
}
