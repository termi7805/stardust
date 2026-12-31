use std::{
    ops::Range,
    path::{Component, Path, PathBuf},
};

use gpui::{App, FontWeight, HighlightStyle, UnderlineStyle, Window};

use super::{
    explorer::OpenFolder,
    file_view::{OpenFile, OpenSection},
};
use crate::{
    file_icon,
    files::Root,
    page::{Lines, split_lines},
    text::{clean, unescaped},
    theme::*,
};

pub const SLOT: char = '\u{2007}';
pub const PAD: char = '\u{2006}';

#[derive(Debug, PartialEq)]
pub enum Span<'a> {
    Text(&'a str),
    Code(&'a str),
    Bold(Vec<Span<'a>>),
    Link { text: Vec<Span<'a>>, target: &'a str, path: Option<PathBuf> },
}

pub type Highlights = Vec<(Range<usize>, HighlightStyle)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chip {
    Code,
    Key,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub styles: Highlights,
    pub icons: Vec<(usize, &'static str)>,
    pub links: Vec<(Range<usize>, Goal)>,
    pub chips: Vec<(Range<usize>, Chip)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    Web(String),
    Path { path: PathBuf, folder: bool, lines: Option<Lines> },
    Section { path: Option<PathBuf>, name: String },
}

impl Goal {
    pub fn new(target: &str, path: Option<&Path>) -> Self {
        let Some(path) = path else { return Self::Web(target.into()) };
        let named = path.to_string_lossy();
        let (file, _) = split_lines(&named);
        let path = [file.into(), unescaped(file)].into_iter().find(|path: &PathBuf| path.exists());
        let path = path.unwrap_or_else(|| file.into());
        let folder = target.ends_with('/') || path.is_dir();
        Self::Path { path, folder, lines: split_lines(target).1 }
    }

    pub fn told(&self, root: Option<&Root>) -> String {
        match self {
            Self::Web(url) => clean(url, 300),
            Self::Path { path, .. } | Self::Section { path: Some(path), .. } => {
                let inside = root.and_then(|root| path.strip_prefix(root.path()).ok());
                let path = inside.unwrap_or(path);
                clean(&path.to_string_lossy(), 200)
            }
            Self::Section { path: None, name } => format!("#{}", clean(name, 200)),
        }
    }

    pub fn open(&self, root: Option<&Root>, window: &mut Window, cx: &mut App) {
        if let Self::Web(url) = self {
            return cx.open_url(url);
        }
        let Some(root) = root.cloned() else { return };
        match self.clone() {
            Self::Web(_) => {}
            Self::Path { path, folder: true, .. } => {
                window.dispatch_action(Box::new(OpenFolder { root, path }), cx);
            }
            Self::Path { path, lines, .. } => {
                window.dispatch_action(Box::new(OpenFile { root, path, lines }), cx);
            }
            Self::Section { path, name } => {
                if let Some(path) = path.clone() {
                    window.dispatch_action(Box::new(OpenFile { root, path, lines: None }), cx);
                }
                window.dispatch_action(Box::new(OpenSection { path, name }), cx);
            }
        }
    }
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
    if root.is_none() && !(is_web(target) && target.starts_with("https://")) {
        return None;
    }
    let path = match target.strip_prefix("file://") {
        Some(path) => Some(path.split('#').next().filter(|path| !path.is_empty())?.into()),
        None if is_web(target) => None,
        None => {
            let whole = quoted.is_some() || !target.contains(char::is_whitespace);
            let named = target.contains(['/', '.']) || target == text.trim_matches('`');
            let root = root.filter(|_| whole && named)?;
            Some(resolve(root, root, target)?)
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

pub fn is_web(target: &str) -> bool {
    web(target).is_some_and(|w| !w.is_empty() && !w.contains(char::is_whitespace))
}

pub fn resolve(root: &Path, from: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split('#').next().filter(|path| !path.is_empty())?;
    if let Some((scheme, rest)) = path.split_once(':')
        && !scheme.contains(['/', '.'])
        && !rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let mut full = PathBuf::new();
    for part in from.join(path).components() {
        match part {
            Component::ParentDir if !full.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            part => full.push(part),
        }
    }
    full.starts_with(root).then_some(full)
}

pub fn poses(text: &str, target: &str) -> bool {
    let text = text.trim();
    let host = web(text).unwrap_or(text).split(['/', '?', '#', ':']).next().unwrap_or_default();
    let ending = host.rsplit_once('.').map_or("", |(_, ending)| ending);
    let named = ending.len() > 1 && ending.chars().all(char::is_alphabetic);
    let address = named && !host.contains(char::is_whitespace);
    (address || text.contains("://")) && hides(web(text).unwrap_or(text), target)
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
            Span::Text(text) => out.push(text, base),
            Span::Code(code) => out.code(code, base),
            Span::Bold(inner) => paint_into(inner, bold(base), out),
            Span::Link { text, target, path } => {
                let goal = Goal::new(target, path.as_deref());
                let link = out.begin_link(&goal);
                paint_into(text, blue(base), out);
                out.end_link(link, goal, target, base);
            }
        }
    }
}

pub fn bold(base: HighlightStyle) -> HighlightStyle {
    HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..base }
}

pub fn blue(base: HighlightStyle) -> HighlightStyle {
    HighlightStyle {
        color: Some(COLOR_ACCENT_CERENKOV.into()),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(fade(COLOR_ACCENT_CERENKOV, 0.5).into()),
            wavy: false,
        }),
        ..base
    }
}

pub fn gray(base: HighlightStyle) -> HighlightStyle {
    HighlightStyle { color: Some(COLOR_TEXT_MUTED.into()), ..base }
}

impl Inline {
    pub fn push(&mut self, text: &str, style: HighlightStyle) {
        let start = self.text.len();
        self.text.push_str(text);
        if text.is_empty() || style == HighlightStyle::default() {
            return;
        }
        let after_chip = self.chips.last().is_some_and(|(range, _)| range.end == start);
        match self.styles.last_mut() {
            Some((range, last)) if range.end == start && *last == style && !after_chip => {
                range.end = self.text.len();
            }
            _ => self.styles.push((start..self.text.len(), style)),
        }
    }

    pub fn code(&mut self, code: &str, base: HighlightStyle) {
        let style = HighlightStyle {
            color: Some(COLOR_ACCENT_CERENKOV.into()),
            background_color: Some(COLOR_SURFACE_ELEVATED.into()),
            ..base
        };
        self.push(code, style);
    }

    pub fn chip(&mut self, text: &str, base: HighlightStyle, chip: Chip) {
        if !text.is_empty() {
            self.text.push(PAD);
            let start = self.text.len();
            self.text.push_str(text);
            let color = base.color.or(Some(COLOR_TEXT_PRIMARY.into()));
            let style = HighlightStyle { color, underline: None, ..base };
            self.styles.push((start..self.text.len(), style));
            self.chips.push((start..self.text.len(), chip));
            self.text.push(PAD);
        }
    }

    pub fn begin_link(&mut self, goal: &Goal) -> Range<usize> {
        let from = self.text.len();
        let icon = match goal {
            Goal::Path { folder: true, .. } => Some("folder"),
            Goal::Path { path, .. } | Goal::Section { path: Some(path), .. } => {
                Some(file_icon::of(path).unwrap_or("file"))
            }
            Goal::Web(_) | Goal::Section { .. } => None,
        };
        if let Some(icon) = icon {
            self.icons.push((from, icon));
            self.text.extend([SLOT; 2]);
        }
        from..self.text.len()
    }

    pub fn end_link(
        &mut self,
        begun: Range<usize>,
        goal: Goal,
        target: &str,
        base: HighlightStyle,
    ) {
        self.links.push((begun.start..self.text.len(), goal));
        if hides(&self.text[begun.end..], target) {
            self.push(&format!(" ({target})"), gray(base));
        }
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
        let inside = || resolve(Path::new("/p"), Path::new("/p"), target);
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
    fn without_a_folder_only_secure_pages_are_links() {
        let page = "https://example.com/a";
        let line = format!("[a]({page})");
        assert_eq!(parse(&line, None), [link("a", page)]);
        assert_eq!(paint(&parse(&line, None)).text, format!("a ({page})"));
        for target in [
            "http://example.com/a",
            "file:///etc/passwd",
            "/etc/passwd",
            "../a.rs",
            "src/a.rs",
            "javascript:alert(1)",
            "ssh://example.com",
            "vscode://file/etc/passwd",
            "HTTPS://example.com",
            "https://",
        ] {
            let line = format!("[a]({target}) **[b]({target})**");
            assert!(paint(&parse(&line, None)).links.is_empty(), "{target}");
        }
    }

    #[test]
    fn paths_inside_the_project_are_links() {
        for (target, path) in [
            ("src/a.rs", "/p/src/a.rs"),
            ("./src/../docs/a.md#L3", "/p/docs/a.md"),
            ("a.rs:12", "/p/a.rs:12"),
            ("/p/src/a.rs", "/p/src/a.rs"),
        ] {
            assert_eq!(resolve(Path::new("/p"), Path::new("/p"), target), Some(path.into()));
            let line = format!("[a]({target})");
            assert_eq!(parse(&line, root()), [link("a", target)]);
            assert_eq!(parse(&line, None), [Text(&line)]);
        }
        assert_eq!(parse("[LICENSE](LICENSE)", root()), [link("LICENSE", "LICENSE")]);
        assert_eq!(parse("[a](<src/a b.rs>)", root()), [link("a", "src/a b.rs")]);
        assert_eq!(resolve(Path::new("/p"), Path::new("/p"), "/p2/a.rs"), None);
    }

    #[test]
    fn an_icon_tells_files_from_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("LICENSE"), "").unwrap();
        let line = "[src](src) [LICENSE](LICENSE) [a](no/) [b](no.rs) [c](https://c.example)";
        let Inline { text, icons, .. } = paint(&parse(line, Some(dir.path())));
        let names: Vec<_> = icons.iter().map(|(_, icon)| *icon).collect();
        assert_eq!(names, ["folder", "file-license", "folder", "file-rust"]);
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
    fn a_text_that_poses_as_another_address_is_told() {
        for text in ["https://b.example", "b.example", "www.b.example/x", " b.example ", "x://b"] {
            assert!(poses(text, "https://a.example/"), "{text}");
        }
        for text in ["a", "a.example", "https://a.example", "see b.example", "1.0.2", "#2", ""] {
            assert!(!poses(text, "https://a.example/"), "{text}");
        }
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
