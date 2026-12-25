use std::{
    ffi::OsString,
    ops::Range,
    os::unix::ffi::OsStringExt,
    path::{Component, Path, PathBuf},
};

use gpui::{App, FontWeight, HighlightStyle, UnderlineStyle, Window, px};

use super::{explorer::OpenFolder, file_view::OpenFile};
use crate::{
    files::Root,
    page::{Lines, split_lines},
    theme::*,
};

pub const SLOT: char = '\u{2007}';

#[derive(Debug, PartialEq)]
pub enum Span<'a> {
    Text(&'a str),
    Code(&'a str),
    Bold(Vec<Span<'a>>),
    Link { text: Vec<Span<'a>>, target: &'a str, path: Option<PathBuf> },
}

pub type Highlights = Vec<(Range<usize>, HighlightStyle)>;

#[derive(Default)]
pub struct Inline {
    pub text: String,
    pub styles: Highlights,
    pub icons: Vec<(usize, &'static str)>,
    pub links: Vec<(Range<usize>, Goal)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    Web(String),
    Path { path: PathBuf, folder: bool, lines: Option<Lines> },
}

impl Goal {
    fn new(target: &str, path: Option<&Path>) -> Self {
        let Some(path) = path else { return Self::Web(target.into()) };
        let named = path.to_string_lossy();
        let (file, _) = split_lines(&named);
        let path = [file.into(), unescaped(file)].into_iter().find(|path: &PathBuf| path.exists());
        let path = path.unwrap_or_else(|| file.into());
        let folder = target.ends_with('/') || path.is_dir();
        Self::Path { path, folder, lines: split_lines(target).1 }
    }

    pub fn open(&self, root: &Root, window: &mut Window, cx: &mut App) {
        let root = root.clone();
        match self.clone() {
            Self::Web(url) => cx.open_url(&url),
            Self::Path { path, folder: true, .. } => {
                window.dispatch_action(Box::new(OpenFolder { root, path }), cx);
            }
            Self::Path { path, lines, .. } => {
                window.dispatch_action(Box::new(OpenFile { root, path, lines }), cx);
            }
        }
    }
}

fn unescaped(path: &str) -> PathBuf {
    let (mut out, mut rest) = (vec![], path.as_bytes());
    while let [first, tail @ ..] = rest {
        let code = tail.get(..2).filter(|code| *first == b'%' && code.is_ascii());
        let code = code.and_then(|code| u8::from_str_radix(str::from_utf8(code).ok()?, 16).ok());
        out.push(code.filter(|code| *code != 0).unwrap_or(*first));
        rest = if code.is_some_and(|code| code != 0) { &tail[2..] } else { tail };
    }
    OsString::from_vec(out).into()
}

pub fn parse<'a>(line: &'a str, root: Option<&Path>) -> Vec<Span<'a>> {
    spans(line, true, root)
}

fn spans<'a>(line: &'a str, links: bool, root: Option<&Path>) -> Vec<Span<'a>> {
    let mut out = vec![];
    let (mut plain, mut at) = (0, 0);
    while let Some(next) = line[at..].find(['`', '*', '[']) {
        let start = at + next;
        let rest = &line[start..];
        let found = match rest.as_bytes()[0] {
            b'`' => delimited(rest, "`").map(|(code, len)| (Span::Code(code), len)),
            b'*' => {
                delimited(rest, "**").map(|(bold, len)| (Span::Bold(spans(bold, links, root)), len))
            }
            _ if links => link(rest, root),
            _ => None,
        };
        let Some((span, len)) = found else {
            at = start + if rest.starts_with("**") { 2 } else { 1 };
            continue;
        };
        if plain < start {
            out.push(Span::Text(&line[plain..start]));
        }
        out.push(span);
        at = start + len;
        plain = at;
    }
    if plain < line.len() {
        out.push(Span::Text(&line[plain..]));
    }
    out
}

fn delimited<'a>(rest: &'a str, mark: &str) -> Option<(&'a str, usize)> {
    let inner = rest.strip_prefix(mark)?;
    let end = inner.find(mark).filter(|end| *end > 0)?;
    Some((&inner[..end], end + 2 * mark.len()))
}

fn link<'a>(rest: &'a str, root: Option<&Path>) -> Option<(Span<'a>, usize)> {
    let close = closing(rest, b'[', b']')?;
    let text = &rest[1..close];
    let tail = &rest[close + 1..];
    if text.trim().is_empty() || !tail.starts_with('(') {
        return None;
    }
    let end = closing(tail, b'(', b')')?;
    let target = tail[1..end].trim();
    let quoted = target.strip_prefix('<').and_then(|t| t.strip_suffix('>'));
    let target = quoted.unwrap_or(target);
    let path = match target.strip_prefix("file://") {
        Some(path) => Some(path.split('#').next().filter(|path| !path.is_empty())?.into()),
        None if is_web(target) => None,
        None => {
            let whole = quoted.is_some() || !target.contains(char::is_whitespace);
            let named = target.contains(['/', '.']) || target == text.trim_matches('`');
            Some(resolve(root.filter(|_| whole && named)?, target)?)
        }
    };
    Some((Span::Link { text: spans(text, false, root), target, path }, close + end + 2))
}

fn closing(rest: &str, open: u8, close: u8) -> Option<usize> {
    let (mut depth, mut at) = (0, 0);
    while let Some(&byte) = rest.as_bytes().get(at) {
        if byte == b'`'
            && open == b'['
            && let Some((_, len)) = delimited(&rest[at..], "`")
        {
            at += len;
            continue;
        }
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
        at += 1;
    }
    None
}

fn web(target: &str) -> Option<&str> {
    target.strip_prefix("https://").or(target.strip_prefix("http://"))
}

fn is_web(target: &str) -> bool {
    web(target).is_some_and(|w| !w.is_empty() && !w.contains(char::is_whitespace))
}

fn resolve(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split('#').next().filter(|path| !path.is_empty())?;
    if let Some((scheme, rest)) = path.split_once(':')
        && !scheme.contains(['/', '.'])
        && !rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let mut full = PathBuf::new();
    for part in root.join(path).components() {
        match part {
            Component::ParentDir if !full.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            part => full.push(part),
        }
    }
    full.starts_with(root).then_some(full)
}

fn hides(text: &str, target: &str) -> bool {
    web(target).is_some_and(|address| {
        let text = text.trim();
        text != target && text.trim_end_matches('/') != address.trim_end_matches('/')
    })
}

pub fn paint(spans: &[Span]) -> Inline {
    let mut out = Inline::default();
    paint_into(spans, HighlightStyle::default(), &mut out);
    out
}

fn paint_into(spans: &[Span], base: HighlightStyle, out: &mut Inline) {
    for span in spans {
        match span {
            Span::Text(text) => push(text, base, out),
            Span::Code(code) => {
                let style = HighlightStyle {
                    color: Some(COLOR_ACCENT_CERENKOV.into()),
                    background_color: Some(COLOR_SURFACE_ELEVATED.into()),
                    ..base
                };
                push(code, style, out);
            }
            Span::Bold(inner) => {
                let bold = HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..base };
                paint_into(inner, bold, out);
            }
            Span::Link { text, target, path } => {
                let (from, goal) = (out.text.len(), Goal::new(target, path.as_deref()));
                if let Goal::Path { folder, .. } = goal {
                    out.icons.push((from, if folder { "folder" } else { "file" }));
                    out.text.extend([SLOT; 2]);
                }
                let start = out.text.len();
                let blue = HighlightStyle {
                    color: Some(COLOR_ACCENT_CERENKOV.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(fade(COLOR_ACCENT_CERENKOV, 0.5).into()),
                        wavy: false,
                    }),
                    ..base
                };
                paint_into(text, blue, out);
                out.links.push((from..out.text.len(), goal));
                if hides(&out.text[start..], target) {
                    let gray = HighlightStyle { color: Some(COLOR_TEXT_MUTED.into()), ..base };
                    push(&format!(" ({target})"), gray, out);
                }
            }
        }
    }
}

fn push(text: &str, style: HighlightStyle, out: &mut Inline) {
    let start = out.text.len();
    out.text.push_str(text);
    if style != HighlightStyle::default() {
        out.styles.push((start..out.text.len(), style));
    }
}

#[cfg(test)]
mod tests {
    use super::{Span::*, *};

    fn link<'a>(text: &'a str, target: &'a str) -> Span<'a> {
        linked(vec![Text(text)], target)
    }

    fn linked<'a>(text: Vec<Span<'a>>, target: &'a str) -> Span<'a> {
        let file = target.strip_prefix("file://").map(|path| path.split('#').next().unwrap());
        let inside = || resolve(Path::new("/p"), target);
        let path = if is_web(target) { None } else { file.map(PathBuf::from).or_else(inside) };
        Link { text, target, path }
    }

    fn root() -> Option<&'static Path> {
        Some(Path::new("/p"))
    }

    fn shown(line: &str) -> String {
        paint(&parse(line, root())).text.replace(SLOT, "")
    }

    #[test]
    fn file_links_show_only_their_text() {
        let line = "Mira [0001-stack.md](file:///home/x/docs/adr/0001-stack.md) y [b](file:///b).";
        assert_eq!(
            parse(line, root()),
            [
                Text("Mira "),
                link("0001-stack.md", "file:///home/x/docs/adr/0001-stack.md"),
                Text(" y "),
                link("b", "file:///b"),
                Text("."),
            ]
        );
        assert_eq!(shown(line), "Mira 0001-stack.md y b.");
        assert_eq!(parse("[a](file:///a.rs#L10-L20)", root()), [link("a", "file:///a.rs#L10-L20")]);
        assert_eq!(parse("[a](file:///a (1).rs)", root()), [link("a", "file:///a (1).rs")]);
        assert_eq!(parse("[a](<file:///a b.rs>)", root()), [link("a", "file:///a b.rs")]);
        assert_eq!(parse("[v[0]](file:///v.rs)", root()), [link("v[0]", "file:///v.rs")]);
    }

    #[test]
    fn links_mix_with_code_and_bold() {
        let code = || linked(vec![Code("a.rs")], "file:///a.rs");
        assert_eq!(parse("[`a.rs`](file:///a.rs)", root()), [code()]);
        assert_eq!(
            parse("**ver [`a.rs`](file:///a.rs)**", root()),
            [Bold(vec![Text("ver "), code()])]
        );
        assert_eq!(
            parse("[**a**](file:///a)", root()),
            [linked(vec![Bold(vec![Text("a")])], "file:///a")]
        );
        assert_eq!(parse("[`a]`](file:///a)", root()), [linked(vec![Code("a]")], "file:///a")]);
    }

    #[test]
    fn what_is_not_a_link_stays_literal() {
        for line in [
            "vec[0](x)",
            "[ ]",
            "[x] tarea",
            "[ ](file:///a)",
            "[a](file://)",
            "[a](https://)",
            "[a](javascript:x)",
            "[a](mailto:a@b.example)",
            "[a](../fuera.rs)",
            "[a](src/../../p2/a.rs)",
            "[a](/etc/passwd)",
            "[a](ver a.rs)",
            "[a](#titulo)",
            "[a] (file:///a)",
            "2 * 3 ** 4",
            "[[[",
            "``",
            "",
        ] {
            assert_eq!(shown(line), line);
            assert!(paint(&parse(line, root())).styles.is_empty(), "{line}");
        }
        assert_eq!(parse("`[a](file:///a)`", root()), [Code("[a](file:///a)")]);
    }

    #[test]
    fn paths_inside_the_project_are_links() {
        for (target, path) in [
            ("src/a.rs", "/p/src/a.rs"),
            ("./src/../docs/a.md#L3", "/p/docs/a.md"),
            ("a.rs:12", "/p/a.rs:12"),
            ("/p/src/a.rs", "/p/src/a.rs"),
        ] {
            assert_eq!(resolve(Path::new("/p"), target), Some(path.into()));
            let line = format!("[a]({target})");
            assert_eq!(parse(&line, root()), [link("a", target)]);
            assert_eq!(parse(&line, None), [Text(&line)]);
        }
        assert_eq!(parse("[LICENSE](LICENSE)", root()), [link("LICENSE", "LICENSE")]);
        assert_eq!(parse("[a](<src/a b.rs>)", root()), [link("a", "src/a b.rs")]);
        assert_eq!(resolve(Path::new("/p"), "/p2/a.rs"), None);
    }

    #[test]
    fn an_icon_tells_files_from_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("LICENSE"), "").unwrap();
        let line = "[src](src) [LICENSE](LICENSE) [a](no/) [b](no.rs) [c](https://c.example)";
        let Inline { text, icons, .. } = paint(&parse(line, Some(dir.path())));
        let names: Vec<_> = icons.iter().map(|(_, icon)| *icon).collect();
        assert_eq!(names, ["folder", "file", "folder", "file"]);
        assert!(icons.iter().all(|(at, _)| text[*at..].starts_with(SLOT)));
    }

    #[test]
    fn a_link_knows_where_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("a b.rs"), "").unwrap();
        let goal = |target: &str| {
            let line = format!("ver [**a**]({target}).");
            let Inline { text, links, .. } = paint(&parse(&line, Some(dir.path())));
            let [(range, goal)] = &links[..] else { panic!("{links:?}") };
            assert_eq!(text[range.clone()].trim_matches(SLOT), "a");
            goal.clone()
        };
        let path = |name: &str, folder, lines| {
            let path = dir.path().join(name);
            Goal::Path { path, folder, lines }
        };
        assert_eq!(goal("x.rs"), path("x.rs", false, None));
        assert_eq!(goal("x.rs:12"), path("x.rs", false, Some(12..=12)));
        assert_eq!(goal("x.rs:12:5"), path("x.rs", false, Some(12..=12)));
        assert_eq!(goal("x.rs#L10-L20"), path("x.rs", false, Some(10..=20)));
        assert_eq!(goal("x.md#titulo"), path("x.md", false, None));
        assert_eq!(goal("./src"), path("src", true, None));
        assert_eq!(goal("no/"), path("no", true, None));
        let encoded = format!("file://{}/a%20b.rs#L3", dir.path().display());
        assert_eq!(goal(&encoded), path("a b.rs", false, Some(3..=3)));
        assert_eq!(goal("100%.rs"), path("100%.rs", false, None));
        assert_eq!(goal("https://a.example/x:1"), Goal::Web("https://a.example/x:1".into()));
    }

    #[test]
    fn web_links_never_hide_where_they_go() {
        assert_eq!(shown("[banco](https://malo.example)"), "banco (https://malo.example)");
        assert_eq!(
            shown("[https://a.example](https://b.example)"),
            "https://a.example (https://b.example)"
        );
        assert_eq!(shown("[https://a.example/x](https://a.example/x)"), "https://a.example/x");
        assert_eq!(shown("[a.example](https://a.example/)"), "a.example");
    }

    #[test]
    fn half_received_lines_never_panic() {
        let line = "ñ **日[`本`.rs](file:///ñ/日.rs#L1) ✓** [é](https://é.example) `[ñ](` 🚀";
        for (end, _) in line.char_indices().chain([(line.len(), ' ')]) {
            let Inline { text, styles, .. } = paint(&parse(&line[..end], root()));
            let mut last = 0;
            for (range, _) in styles {
                assert!(last <= range.start && range.start < range.end);
                assert!(text.get(range.clone()).is_some());
                last = range.end;
            }
        }
        let cut = "ver [a.rs](file:///ho";
        assert_eq!(parse(cut, root()), [Text(cut)]);
    }

    #[test]
    fn links_are_blue_and_differ_from_code() {
        let Inline { styles, .. } =
            paint(&parse("[a](file:///a) `a` [b](https://b.example)", root()));
        let [(_, file), (_, code), (_, site), (_, address)] = &styles[..] else {
            panic!("{styles:?}");
        };
        assert_eq!(file.color, Some(COLOR_ACCENT_CERENKOV.into()));
        assert_eq!(file, site);
        assert!(file.underline.is_some() && file.background_color.is_none());
        assert!(code.underline.is_none() && code.background_color.is_some());
        assert_eq!(address.color, Some(COLOR_TEXT_MUTED.into()));
    }
}
