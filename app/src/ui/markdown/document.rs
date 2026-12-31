use std::{
    collections::HashMap,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use gpui::{FontStyle, HighlightStyle, StrikethroughStyle};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Options,
    Parser, Tag, TagEnd,
};
use stardust_core::is_deceptive;

use super::{
    super::{
        inline::{Chip, Goal, Inline, SLOT, blue, bold, gray, is_web, poses, resolve},
        select::Join,
    },
    Block, Column, Ends, Kind, Layer, Length, Mark, Notice, Row, Shot, Side,
    gauge::Gauge,
    html::{self, Part},
};
use crate::{files::Root, ink::style, syntax, text::unescaped, theme::*};

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_EVENTS: usize = 1_000_000;
const MAX_BLOCKS: usize = 200_000;
const MAX_LAYERS: usize = 8;
const MAX_COLUMNS: usize = 24;
const LONG_TEXT: usize = 4 * 1024;
const LONG_CELL: usize = 1024;
const MOST_RAISED: usize = 3;
pub const MOST_WIDE: f32 = 80.;
const CODE_LINES: usize = 40;
const MAX_SHOTS: usize = 24;
const MAX_OPEN: usize = 64;
const SHOWN_TARGET: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub from: Range<usize>,
    pub piece: usize,
}

#[derive(Debug, Default, PartialEq)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub spots: Vec<Spot>,
    pub shared: Vec<usize>,
    pub pieces: usize,
    titles: HashMap<String, usize>,
}

#[derive(Debug)]
pub struct Place {
    gauge: Gauge,
    root: PathBuf,
    real: Option<PathBuf>,
    folder: PathBuf,
}

impl Place {
    pub fn new(root: &Root, file: &Path) -> Self {
        let whole = root.join(file);
        Self {
            gauge: Gauge::default(),
            root: root.path().to_owned(),
            real: stardust_system::files::real(root.path()).ok(),
            folder: whole.parent().unwrap_or(root.path()).to_owned(),
        }
    }

    pub fn measuring(self, gauge: Gauge) -> Self {
        Self { gauge, ..self }
    }

    fn goal(&self, target: &str) -> Option<Goal> {
        let target = target.trim();
        if is_web(target) {
            return Some(Goal::Web(target.into()));
        }
        let decoded = |name: &str| unescaped(name).to_string_lossy().to_lowercase();
        if let Some(name) = target.strip_prefix('#') {
            return Some(Goal::Section { path: None, name: decoded(name) });
        }
        let file = target.strip_prefix("file://");
        let target = file.unwrap_or(target);
        let bare = target.split(['?', '#']).next().unwrap_or_default();
        let goal = [target, bare].into_iter().find_map(|target| {
            let from_root = || {
                let inside = target.strip_prefix('/').filter(|_| file.is_none())?;
                resolve(&self.root, &self.root, inside)
            };
            let path = resolve(&self.root, &self.folder, target).or_else(from_root)?;
            Some(Goal::new(target, Some(&path))).filter(|goal| target == bare || exists(goal))
        })?;
        let Goal::Path { path, folder, lines: None } = goal else {
            return Some(goal).filter(|goal| self.holds(goal));
        };
        let name = target.split_once('#').map(|(_, name)| name).filter(|name| !name.is_empty());
        let lines = Goal::new(target, Some(&path));
        let goal = match (name, lines) {
            (_, Goal::Path { lines: Some(lines), .. }) => {
                Goal::Path { path, folder, lines: Some(lines) }
            }
            (Some(name), _) if syntax::Lang::is_markdown(&path) => {
                Goal::Section { path: Some(path), name: decoded(name) }
            }
            _ => Goal::Path { path, folder, lines: None },
        };
        Some(goal).filter(|goal| self.holds(goal))
    }

    fn holds(&self, goal: &Goal) -> bool {
        let (Goal::Path { path, .. } | Goal::Section { path: Some(path), .. }) = goal else {
            return true;
        };
        if path.components().any(|part| part == Component::ParentDir) {
            return false;
        }
        let real = path.ancestors().find_map(|path| stardust_system::files::real(path).ok());
        real.zip(self.real.as_ref()).is_some_and(|(path, root)| path.starts_with(root))
    }
}

fn exists(goal: &Goal) -> bool {
    matches!(goal, Goal::Path { path, .. } if path.exists())
}

struct Held {
    layer: Layer,
    fresh: bool,
    open: usize,
}

struct List {
    next: Option<u64>,
    begun: bool,
}

struct Link {
    begun: Range<usize>,
    goal: Option<Goal>,
    target: String,
    tag: bool,
    drawn: bool,
}

struct Picture {
    target: String,
    alt: String,
    from: Range<usize>,
}

struct Html {
    text: String,
    from: Range<usize>,
    parts: Vec<(usize, usize)>,
}

struct Code {
    label: String,
    text: String,
    from: Range<usize>,
    parts: Vec<(usize, usize)>,
}

type Lined = (bool, Vec<Inline>, Range<usize>);

struct Table {
    sides: Vec<Side>,
    rows: Vec<Lined>,
}

struct Reader<'a> {
    place: &'a Place,
    out: Document,
    goals: HashMap<String, Option<Goal>>,
    slugs: HashMap<String, usize>,
    held: Vec<Held>,
    lists: Vec<List>,
    styles: Vec<(&'static str, HighlightStyle)>,
    open: Vec<(&'static str, Side)>,
    small: usize,
    raise: Option<bool>,
    sizes: [bool; 2],
    shots: Option<usize>,
    files: HashMap<PathBuf, bool>,
    line: Inline,
    from: Option<Range<usize>>,
    kind: Kind,
    tight: bool,
    link: Option<Link>,
    picture: Option<Picture>,
    code: Option<Code>,
    html: Option<Html>,
    table: Option<Table>,
}

impl Document {
    pub fn read(text: &str, place: &Place) -> Option<Self> {
        if text.len() > MAX_BYTES {
            return None;
        }
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_GFM
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
        let mut reader = Reader::new(place);
        let events = Parser::new_ext(text, options).into_offset_iter();
        for (count, (event, range)) in events.enumerate() {
            if count >= MAX_EVENTS || reader.out.blocks.len() >= MAX_BLOCKS {
                return None;
            }
            reader.take(event, range);
        }
        reader.flush();
        (reader.out.blocks.len() < MAX_BLOCKS).then_some(reader.out)
    }

    pub fn block_at(&self, at: usize) -> usize {
        self.spots.partition_point(|spot| spot.from.start <= at).saturating_sub(1)
    }

    pub fn section(&self, name: &str) -> Option<usize> {
        let top = name.is_empty() || name == "top";
        self.titles.get(name).copied().or(top.then_some(0))
    }

    pub fn same(&self, old: &Self) -> (usize, usize) {
        let both = || self.blocks.iter().zip(&old.blocks);
        let head = both().take_while(|(new, old)| new == old).count();
        let most = self.blocks.len().min(old.blocks.len()) - head;
        let ends = self.blocks.iter().rev().zip(old.blocks.iter().rev());
        (head, ends.take(most).take_while(|(new, old)| new == old).count())
    }
}

impl<'a> Reader<'a> {
    fn new(place: &'a Place) -> Self {
        Self {
            place,
            out: Document::default(),
            goals: HashMap::new(),
            slugs: HashMap::new(),
            held: vec![],
            lists: vec![],
            styles: vec![],
            open: vec![],
            small: 0,
            raise: None,
            sizes: [false; 2],
            shots: None,
            files: HashMap::new(),
            line: Inline::default(),
            from: None,
            kind: Kind::Text,
            tight: true,
            link: None,
            picture: None,
            code: None,
            html: None,
            table: None,
        }
    }

    fn style(&self) -> HighlightStyle {
        self.styles.last().map_or_else(HighlightStyle::default, |(_, style)| *style)
    }

    fn lean(&mut self, change: impl FnOnce(HighlightStyle) -> HighlightStyle) {
        self.styles.push(("", change(self.style())));
    }

    fn end_style(&mut self, name: &str) {
        let own = self.styles.iter().rposition(|(name, _)| name.is_empty());
        let from = own.map_or(0, |own| own + 1);
        if let Some(at) = self.styles[from..].iter().rposition(|(own, _)| *own == name) {
            self.styles.truncate(from + at);
        }
    }

    fn note(&mut self, name: &str, range: &Range<usize>) {
        if self.picture.is_some() {
            return;
        }
        let raised = raised_text(name, true).unwrap_or_else(|| format!("[{name}]"));
        if self.link.is_some() {
            return self.words(&raised, range, true);
        }
        self.here(range);
        let start = self.line.text.len();
        let style = HighlightStyle { underline: None, ..blue(self.style()) };
        self.line.push(&raised, style);
        let goal = Goal::Section { path: None, name: note_name(name) };
        self.line.links.push((start..self.line.text.len(), goal));
        self.sizes[0] = true;
    }

    fn upright(&mut self) {
        let own = self.styles.iter().rposition(|(name, _)| name.is_empty());
        self.styles.truncate(own.unwrap_or_default());
    }

    fn is_file(&mut self, path: &Path) -> bool {
        if let Some(is) = self.files.get(path) {
            return *is;
        }
        let is = path.is_file();
        self.files.insert(path.to_owned(), is);
        is
    }

    fn goal(&mut self, target: &str) -> Option<Goal> {
        if let Some(goal) = self.goals.get(target) {
            return goal.clone();
        }
        let goal = self.place.goal(target);
        self.goals.insert(target.into(), goal.clone());
        goal
    }

    fn take(&mut self, event: Event, range: Range<usize>) {
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text, range),
            Event::Code(code) => match &mut self.picture {
                Some(picture) => picture.alt.push_str(&code),
                None => {
                    self.here(&range);
                    self.line.chip(&plain(&code), self.style(), Chip::Code);
                    self.sizes[usize::from(self.small > 0)] = true;
                }
            },
            Event::Html(html) => {
                if let Some(all) = &mut self.html {
                    all.parts.push((all.text.len(), range.start));
                    all.text.push_str(&html);
                }
            }
            Event::InlineHtml(tag) => self.tag(&tag, &range),
            Event::FootnoteReference(name) => self.note(&plain(&name), &range),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.words(&text, &range, false),
            Event::SoftBreak => self.pause(" ", &range),
            Event::HardBreak => self.pause("\n", &range),
            Event::Rule => {
                self.flush();
                self.emit(Kind::Rule, Inline::default(), Join::Break, range);
            }
            Event::TaskListMarker(done) => {
                if let Some(Held { layer: Layer::Item { mark, .. }, .. }) = self.held.last_mut() {
                    *mark = Mark::Task(done);
                }
            }
        }
    }

    fn here(&mut self, range: &Range<usize>) {
        let from = self.from.get_or_insert_with(|| range.clone());
        from.end = from.end.max(range.end);
    }

    fn pause(&mut self, gap: &str, range: &Range<usize>) {
        match &mut self.picture {
            Some(picture) => picture.alt.push(' '),
            None if self.line.text.is_empty() => {}
            None => self.words(gap, range, false),
        }
    }

    fn words(&mut self, text: &str, range: &Range<usize>, dim: bool) {
        if let Some(picture) = &mut self.picture {
            return picture.alt.push_str(text);
        }
        let text = plain(text);
        let text = if self.line.text.is_empty() { text.trim_start() } else { &text };
        if text.is_empty() {
            return;
        }
        self.here(range);
        let style = if dim { gray(self.style()) } else { self.style() };
        let chip = self.styles.iter().rev().find_map(|(name, _)| match *name {
            "code" | "samp" | "tt" => Some(Chip::Code),
            "kbd" => Some(Chip::Key),
            _ => None,
        });
        let raised = self.raise.filter(|_| self.small > 0 && !self.line.text.is_empty());
        match (chip, raised.and_then(|up| raised_text(text, up))) {
            (Some(chip), _) => self.line.chip(text, style, chip),
            (None, Some(raised)) => self.line.push(&raised, style),
            (None, None) => self.line.push(text, style),
        }
        self.sizes[usize::from(self.small > 0)] |= !text.trim().is_empty();
    }

    fn text(&mut self, text: &str, range: Range<usize>) {
        if let Some(code) = &mut self.code {
            code.parts.push((code.text.len(), range.start));
            code.text.push_str(&plain(text));
        } else {
            self.words(text, &range, false);
        }
    }

    fn tag(&mut self, text: &str, range: &Range<usize>) {
        match html::Tag::read(text) {
            Some(tag) => self.mark(&tag, range),
            None if text.starts_with("<!--") => {}
            None => self.words(text, range, true),
        }
    }

    fn mark(&mut self, tag: &html::Tag, range: &Range<usize>) {
        if self.picture.is_some() {
            return;
        }
        if let Some(name) = tag.get("id").or(tag.get("name")).filter(|name| !name.is_empty()) {
            let at = self.out.blocks.len();
            self.out.titles.entry(name.to_lowercase()).or_insert(at);
        }
        match (tag.name, tag.closes) {
            ("br", _) => {
                self.shots = None;
                self.pause("\n", range);
            }
            ("img", false) => {
                let length = |name| tag.get(name).and_then(Length::read);
                let size = [length("width"), length("height")];
                let alt = tag.get("alt").unwrap_or_default();
                self.shoot(tag.get("src").unwrap_or_default(), alt, size, range);
            }
            ("sub" | "sup" | "small", false) => {
                self.small += 1;
                self.raise = (tag.name != "small").then_some(tag.name == "sup");
            }
            ("sub" | "sup" | "small", true) => {
                self.small = self.small.saturating_sub(1);
                self.raise = None;
            }
            ("code" | "samp" | "tt" | "kbd", false) => self.styles.push((tag.name, self.style())),
            ("b" | "strong", false) => self.styles.push((tag.name, bold(self.style()))),
            ("i" | "em" | "var", false) => self.styles.push((tag.name, italic(self.style()))),
            ("s" | "del" | "strike", false) => self.styles.push((tag.name, struck(self.style()))),
            (
                "code" | "samp" | "tt" | "kbd" | "b" | "strong" | "i" | "em" | "var" | "s" | "del"
                | "strike",
                true,
            ) => self.end_style(tag.name),
            ("hr", _) if self.table.is_none() => {
                self.split_line();
                self.emit(Kind::Rule, Inline::default(), Join::Break, range.clone());
            }
            ("summary", closes) if self.table.is_none() => {
                self.split_line();
                self.end_style("summary");
                if !closes {
                    self.here(range);
                    self.styles.push(("summary", bold(self.style())));
                    self.line.icons.push((0, "chevron"));
                    self.line.text.extend([SLOT; 2]);
                }
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", closes) if self.table.is_none() => {
                self.place(tag, closes, range);
                let level = tag.name.as_bytes()[1] - b'0';
                self.kind = if closes { Kind::Text } else { Kind::Title(level) };
            }
            ("a", false) => {
                if let Some(target) = tag.get("href").filter(|_| self.link.is_none()) {
                    self.begin_link(target, true, range);
                }
            }
            ("a", true) if self.link.as_ref().is_some_and(|link| link.tag) => self.end_link(),
            ("div" | "p" | "center" | "details", closes) => self.place(tag, closes, range),
            _ => {}
        }
    }

    fn place(&mut self, tag: &html::Tag, closes: bool, range: &Range<usize>) {
        if self.table.is_some() {
            return self.pause("\n", range);
        }
        self.split_line();
        self.shots = None;
        let base = self.held.last().map_or(0, |held| held.open);
        if closes {
            let own = self.open[base..].iter().rposition(|(name, _)| *name == tag.name);
            if let Some(at) = own {
                self.open.truncate(base + at);
            }
            return;
        }
        self.end_paragraph();
        let side = match tag.get("align").map(str::to_ascii_lowercase).as_deref() {
            Some("center") => Side::Center,
            Some("right") => Side::Right,
            Some("left") => Side::Left,
            _ if tag.name == "center" => Side::Center,
            _ => self.side(),
        };
        if self.open.len() < MAX_OPEN {
            self.open.push((tag.name, side));
        }
    }

    fn side(&self) -> Side {
        self.open.last().map_or(Side::Left, |(_, side)| *side)
    }

    fn end_paragraph(&mut self) {
        let base = self.held.last().map_or(0, |held| held.open);
        if self.open.len() > base {
            self.open.pop_if(|(name, _)| *name == "p");
        }
    }

    fn write_html(&mut self, Html { text, from, parts }: &Html) {
        let source = |at: usize| {
            let part = parts.partition_point(|(start, _)| *start <= at).checked_sub(1);
            part.map_or(from.start, |part| parts[part].1 + at - parts[part].0).min(from.end)
        };
        let mut raw: Option<usize> = None;
        for (range, part) in html::parts(text) {
            if self.out.blocks.len() >= MAX_BLOCKS {
                return;
            }
            let place = source(range.start)..source(range.end);
            match part {
                Part::Text | Part::Note if raw.is_some() => {}
                Part::Note => {}
                Part::Text => {
                    let shown = &text[range];
                    let words: Vec<_> = shown.split_ascii_whitespace().collect();
                    let gap = |at: bool| if at { " " } else { "" };
                    let is_space = |c: char| c.is_ascii_whitespace();
                    let before = gap(shown.starts_with(is_space));
                    let after = gap(shown.ends_with(is_space) && !words.is_empty());
                    let whole = format!("{before}{}{after}", words.join(" "));
                    let double = self.line.text.ends_with([' ', '\n']);
                    let whole = if double { whole.trim_start() } else { &whole };
                    self.words(&html::decoded(whole), &place, false);
                }
                Part::Other if raw.is_none() && !self.line.text.is_empty() => {
                    self.words(&text[range], &place, true);
                }
                Part::Other | Part::Raw => {
                    raw.get_or_insert(range.start);
                }
                Part::Tag(tag) => {
                    if let Some(start) = raw.take() {
                        self.literal(&text[start..range.start], source(start)..place.start);
                    }
                    self.mark(&tag, &place);
                }
            }
        }
        if let Some(start) = raw {
            self.literal(&text[start..], source(start)..from.end);
        }
        self.flush();
    }

    fn literal(&mut self, text: &str, from: Range<usize>) {
        self.flush();
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let mut line = Inline::default();
        line.push(&plain(text), HighlightStyle::default());
        self.write(Kind::Html, line, Join::Break, &from);
    }

    fn start(&mut self, tag: Tag, range: Range<usize>) {
        match tag {
            Tag::Paragraph => self.begin(Kind::Text, range),
            Tag::Heading { level, .. } => self.begin(Kind::Title(depth(level)), range),
            Tag::BlockQuote(None) => self.hold(Layer::Quote),
            Tag::BlockQuote(Some(kind)) => {
                let notice = match kind {
                    BlockQuoteKind::Note => Notice::Note,
                    BlockQuoteKind::Tip => Notice::Tip,
                    BlockQuoteKind::Important => Notice::Important,
                    BlockQuoteKind::Warning => Notice::Warning,
                    BlockQuoteKind::Caution => Notice::Caution,
                };
                self.hold(Layer::Notice { notice, first: true });
            }
            Tag::CodeBlock(kind) => {
                let label = match kind {
                    CodeBlockKind::Fenced(label) => label,
                    CodeBlockKind::Indented => CowStr::Borrowed(""),
                };
                self.begin_code(&label, range);
            }
            Tag::MetadataBlock(_) => self.begin_code("yaml", range),
            Tag::HtmlBlock => {
                self.flush();
                self.html = Some(Html { text: String::new(), from: range, parts: vec![] });
            }
            Tag::List(next) => {
                self.flush();
                self.lists.push(List { next, begun: false });
            }
            Tag::Item => {
                let mark = match self.lists.last_mut().and_then(|list| list.next.as_mut()) {
                    Some(next) => {
                        *next = next.saturating_add(1);
                        Mark::Number(*next - 1)
                    }
                    None => Mark::Bullet,
                };
                self.hold(Layer::Item { mark, depth: 0, first: true });
            }
            Tag::FootnoteDefinition(name) => {
                self.flush();
                let at = self.out.blocks.len();
                self.out.titles.entry(note_name(&name)).or_insert(at);
                let mark = Mark::Note(plain(&name).chars().take(20).collect());
                self.hold(Layer::Item { mark, depth: 0, first: true });
            }
            Tag::Table(sides) => {
                self.flush();
                let side = |side: &Alignment| match side {
                    Alignment::None | Alignment::Left => Side::Left,
                    Alignment::Center => Side::Center,
                    Alignment::Right => Side::Right,
                };
                self.table = Some(Table { sides: sides.iter().map(side).collect(), rows: vec![] });
            }
            Tag::TableHead | Tag::TableRow => {
                let head = matches!(tag, Tag::TableHead);
                if let Some(table) = &mut self.table {
                    table.rows.push((head, vec![], range));
                }
            }
            Tag::TableCell => self.line = Inline::default(),
            Tag::Emphasis => self.lean(italic),
            Tag::Strong => self.lean(bold),
            Tag::Strikethrough => self.lean(struck),
            Tag::Link { link_type, dest_url, .. } => {
                let target = if link_type == LinkType::Email { "" } else { &*dest_url };
                self.begin_link(target, false, &range);
                if let Some(link) = &mut self.link {
                    link.target = plain(&dest_url);
                }
            }
            Tag::Image { dest_url, .. } => {
                self.here(&range);
                let target = dest_url.into();
                self.picture = Some(Picture { target, alt: String::new(), from: range });
            }
            Tag::Superscript
            | Tag::Subscript
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.flush(),
            TagEnd::BlockQuote(_) | TagEnd::FootnoteDefinition => {
                self.flush();
                self.release();
            }
            TagEnd::Item => {
                self.flush();
                let empty = self.held.last().is_some_and(|held| held.fresh);
                if empty {
                    let at = self.out.spots.last().map_or(0, |spot| spot.from.start);
                    self.emit(Kind::Text, Inline::default(), Join::Line, at..at);
                }
                self.release();
                if let Some(list) = self.lists.last_mut() {
                    list.begun = true;
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                if let Some(code) = self.code.take() {
                    self.write_code(&code);
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(html) = self.html.take() {
                    self.write_html(&html);
                }
            }
            TagEnd::TableCell => {
                self.settle();
                let line = cut(std::mem::take(&mut self.line));
                self.from = None;
                if let Some((_, cells, _)) =
                    self.table.as_mut().and_then(|table| table.rows.last_mut())
                    && cells.len() < MAX_COLUMNS
                {
                    cells.push(line);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.write_table(table);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => self.upright(),
            TagEnd::Link => self.end_link(),
            TagEnd::Image => self.end_picture(),
            TagEnd::TableHead
            | TagEnd::TableRow
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition => {}
        }
    }

    fn begin(&mut self, kind: Kind, range: Range<usize>) {
        self.flush();
        self.end_paragraph();
        self.shots = None;
        (self.kind, self.from, self.tight) = (kind, Some(range), false);
    }

    fn hold(&mut self, layer: Layer) {
        self.flush();
        let open = self.open.len();
        self.held.push(Held { layer, fresh: true, open });
    }

    fn release(&mut self) {
        if let Some(held) = self.held.pop() {
            self.open.truncate(held.open);
        }
    }

    fn begin_code(&mut self, label: &str, from: Range<usize>) {
        self.flush();
        let label = label.to_owned();
        self.code = Some(Code { label, text: String::new(), from, parts: vec![] });
    }

    fn begin_link(&mut self, target: &str, tag: bool, range: &Range<usize>) {
        self.here(range);
        let goal = if target.is_empty() { None } else { self.goal(target) };
        let begun = match &goal {
            Some(goal) => self.line.begin_link(goal),
            None => self.line.text.len()..self.line.text.len(),
        };
        let style = if goal.is_some() { blue(self.style()) } else { self.style() };
        self.styles.push((if tag { "a" } else { "" }, style));
        self.link = Some(Link { begun, goal, target: plain(target), tag, drawn: false });
    }

    fn end_link(&mut self) {
        let Some(mut link) = self.link.take() else { return };
        if link.tag {
            self.end_style("a");
        } else {
            self.upright();
        }
        if self.line.text.len() == link.begun.end {
            if link.drawn || link.tag {
                let slots = link.begun.start;
                return self.line.trim(slots);
            }
            let shown = if link.goal.is_some() { blue(self.style()) } else { self.style() };
            self.line.push(&brief(&link.target), shown);
        }
        let style = self.style();
        match link.goal.take() {
            Some(goal) => self.join_link(link.begun, goal, &link.target, style),
            None if self.line.text[link.begun.end..] != link.target => {
                self.line.push(&format!(" ({})", brief(&link.target)), gray(style));
            }
            None => {}
        }
    }

    fn join_link(&mut self, begun: Range<usize>, goal: Goal, target: &str, style: HighlightStyle) {
        if poses(&self.line.text[begun.end..], target) {
            self.line.end_link(begun, goal, target, style);
        } else {
            self.line.links.push((begun.start..self.line.text.len(), goal));
        }
    }

    fn end_picture(&mut self) {
        let Some(Picture { target, alt, from }) = self.picture.take() else { return };
        self.shoot(&target, &alt, [None; 2], &from);
    }

    fn shoot(&mut self, target: &str, alt: &str, size: [Option<Length>; 2], range: &Range<usize>) {
        self.here(range);
        let (alt, shown) = (plain(alt.trim()), brief(&plain(target)));
        let goal = self.goal(target);
        let alt = if alt.is_empty() { shown.clone() } else { alt };
        let style = self.style();
        match goal {
            Some(Goal::Path { path, folder: false, .. })
                if self.table.is_none() && self.is_file(&path) =>
            {
                if let Some(from) = &mut self.from {
                    from.end = range.start.max(from.start);
                }
                self.split_line();
                let goal = self.link.as_ref().and_then(|link| link.goal.clone());
                self.draw(Shot { path, alt, size, goal }, range.clone());
                if let Some(link) = &mut self.link {
                    link.drawn = true;
                }
            }
            Some(_) if self.link.is_some() => self.line.push(&alt, style),
            Some(goal) => {
                let begun = self.line.begin_link(&goal);
                self.line.push(&alt, blue(style));
                self.join_link(begun, goal, &shown, style);
            }
            None if shown.is_empty() => self.line.push(&alt, style),
            None => self.line.push(&format!("{alt} ({shown})"), gray(style)),
        }
    }

    fn draw(&mut self, shot: Shot, from: Range<usize>) {
        let last = self.out.blocks.len().checked_sub(1).filter(|last| self.shots == Some(*last));
        if let Some(last) = last
            && let Kind::Pictures(shots) = &mut self.out.blocks[last].kind
            && shots.len() < MAX_SHOTS
        {
            let spot = &mut self.out.spots[last].from;
            spot.end = spot.end.max(from.end);
            return shots.push(shot);
        }
        self.shots = Some(self.out.blocks.len());
        self.emit(Kind::Pictures(vec![shot]), Inline::default(), Join::Break, from);
    }

    fn split_line(&mut self) {
        if let Some(link) = &mut self.link {
            if let Some(goal) = &link.goal
                && link.begun.end < self.line.text.len()
            {
                self.line.links.push((link.begun.start..self.line.text.len(), goal.clone()));
            } else if link.goal.is_some() {
                self.line.trim(link.begun.start);
            }
            link.begun = 0..0;
        }
        let (kind, tight) = (self.kind.clone(), self.tight);
        self.put();
        (self.kind, self.tight) = (kind, tight);
    }

    fn settle(&mut self) {
        if self.link.as_ref().is_some_and(|link| link.tag) {
            self.end_link();
        }
        self.styles.retain(|(name, _)| name.is_empty());
        (self.small, self.raise) = (0, None);
    }

    fn flush(&mut self) {
        self.settle();
        self.put();
    }

    fn put(&mut self) {
        let mut line = std::mem::take(&mut self.line);
        let from = self.from.take().unwrap_or_default();
        let kind = std::mem::replace(&mut self.kind, Kind::Text);
        let tight = std::mem::replace(&mut self.tight, true);
        let sizes = std::mem::take(&mut self.sizes);
        let shown = line.text.trim_end().len();
        line.trim(shown);
        if line.text.is_empty() {
            return;
        }
        let kind = if (&kind, sizes) == (&Kind::Text, [false, true]) { Kind::Small } else { kind };
        let nested = self.lists.len() > 1 || self.lists.last().is_some_and(|list| list.begun);
        let join = if tight && nested { Join::Line } else { Join::Break };
        if let Kind::Title(_) = kind {
            let name = self.slug(&line.text);
            self.out.titles.insert(name, self.out.blocks.len());
        }
        self.write(kind, line, join, &from);
    }

    fn write(&mut self, kind: Kind, line: Inline, join: Join, from: &Range<usize>) {
        let (whole, mut at) = (line.text.len(), 0);
        for (ix, part) in split(line, LONG_TEXT).into_iter().enumerate() {
            let source = |at: usize| from.start + from.len() * at / whole;
            let end = at + part.text.len();
            let join = if ix > 0 { Join::Same } else { join };
            self.emit(kind.clone(), part, join, source(at)..source(end));
            at = end;
        }
    }

    fn slug(&mut self, title: &str) -> String {
        let kept = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ');
        let name: String = title.to_lowercase().chars().filter(|c| kept(*c)).collect();
        let name = name.trim().replace(' ', "-");
        let seen = self.slugs.entry(name.clone()).or_default();
        *seen += 1;
        if *seen == 1 { name } else { format!("{name}-{}", *seen - 1) }
    }

    fn emit(&mut self, kind: Kind, inline: Inline, join: Join, from: Range<usize>) {
        let side = self.side();
        let held = &mut self.held[..];
        let shown = held.len().min(MAX_LAYERS);
        let shared = held[..shown].iter().position(|held| held.fresh).unwrap_or(shown);
        let layers = held[..shown].iter().map(|held| match &held.layer {
            Layer::Quote => Layer::Quote,
            Layer::Notice { notice, .. } => Layer::Notice { notice: *notice, first: held.fresh },
            Layer::Item { mark, depth, .. } => {
                Layer::Item { mark: mark.clone(), depth: *depth, first: held.fresh }
            }
        });
        let block = Block { kind, inline, layers: layers.collect(), join, side };
        for held in held.iter_mut().rev().take_while(|held| held.fresh) {
            held.fresh = false;
        }
        let start = self.out.spots.last().map_or(0, |spot| spot.from.start).max(from.start);
        let spot = Spot { from: start..from.end.max(start), piece: self.out.pieces };
        self.out.pieces += block.pieces();
        self.out.blocks.push(block);
        self.out.spots.push(spot);
        self.out.shared.push(shared);
    }

    fn write_code(&mut self, code: &Code) {
        let Code { label, text, from, parts } = code;
        let text = text.trim_end_matches('\n');
        let first = text.lines().next().unwrap_or_default();
        let mut state = syntax::Lang::labelled(label, first).map(syntax::State::new);
        let word = label.split([' ', ',', '{', '}']).next().unwrap_or_default();
        let changes = ["diff", "patch"].iter().any(|name| word.eq_ignore_ascii_case(name));
        let source = |at: usize| {
            let part = parts.partition_point(|(start, _)| *start <= at).checked_sub(1);
            part.map_or(from.start, |part| parts[part].1 + at - parts[part].0)
        };
        let (mut chunk, mut spans) = (Inline::default(), vec![]);
        let (mut lines, mut at, mut begun, mut pushed) = (0, 0, 0, 0);
        let (mut join, mut next) = (Join::Break, Join::Line);
        for line in text.split('\n') {
            let changed = if changes { change(line) } else { None };
            for part in split(Inline { text: line.into(), ..Inline::default() }, LONG_TEXT) {
                if lines == CODE_LINES || chunk.text.len() + part.text.len() > 4 * LONG_TEXT {
                    let whole = std::mem::take(&mut chunk);
                    let ends = Ends { first: pushed == 0, last: false };
                    let kind = Kind::Code { label: None, ends };
                    self.emit(kind, whole, join, source(begun)..source(at));
                    (lines, begun, pushed, join) = (0, at, pushed + 1, next);
                }
                if lines > 0 && next == Join::Line {
                    chunk.text.push('\n');
                }
                spans.clear();
                if let Some(state) = &mut state
                    && !changes
                {
                    state.paint(&part.text, &mut spans);
                }
                let start = chunk.text.len();
                chunk.text.push_str(&part.text);
                chunk.styles.extend(spans.iter().map(|(range, tint)| {
                    (start + range.start as usize..start + range.end as usize, style(*tint))
                }));
                let whole = start..chunk.text.len();
                chunk
                    .styles
                    .extend(changed.filter(|_| !whole.is_empty()).map(|style| (whole, style)));
                (lines, at, next) = (lines + 1, at + part.text.len(), Join::Same);
            }
            (at, next) = (at + 1, Join::Line);
        }
        let ends = Ends { first: pushed == 0, last: true };
        self.emit(Kind::Code { label: None, ends }, chunk, join, source(begun)..from.end);
    }

    fn write_table(&mut self, Table { sides, mut rows }: Table) {
        let count = sides.len().clamp(1, MAX_COLUMNS);
        let mut widths = vec![(0_f32, 0_f32); count];
        for (head, cells, _) in &mut rows {
            cells.resize_with(count, Inline::default);
            for ((least, most), cell) in widths.iter_mut().zip(&*cells) {
                let (word, line) = self.place.gauge.widths(cell, *head);
                (*least, *most) = (least.max(word), most.max(line));
            }
            if let Some(last) = cells.last_mut().filter(|_| sides.len() > MAX_COLUMNS) {
                last.push(" …", gray(HighlightStyle::default()));
            }
        }
        let sides = sides.into_iter().chain([Side::Left]);
        let columns = widths.iter().zip(sides);
        let columns =
            columns.map(|((least, most), side)| Column { side, least: *least, most: *most });
        let columns: Arc<[_]> = columns.collect();
        let total = rows.len();
        for (ix, (head, cells, from)) in rows.into_iter().enumerate() {
            let ends = Ends { first: ix == 0, last: ix + 1 == total };
            let row = Row { head, odd: ix % 2 == 1, ends, columns: columns.clone(), cells };
            let join = if ix == 0 { Join::Break } else { Join::Line };
            self.emit(Kind::Row(row), Inline::default(), join, from);
        }
    }
}

impl Inline {
    fn trim(&mut self, len: usize) {
        self.text.truncate(len);
        clip(&mut self.styles, len);
        clip(&mut self.links, len);
        clip(&mut self.chips, len);
        self.icons.retain(|(at, _)| *at < len);
    }
}

fn clip<T>(ranges: &mut Vec<(Range<usize>, T)>, len: usize) {
    ranges.retain_mut(|(range, _)| {
        range.end = range.end.min(len);
        range.start < range.end
    });
}

fn cut(mut line: Inline) -> Inline {
    if line.text.len() > LONG_CELL {
        line.trim(line.text.floor_char_boundary(LONG_CELL));
        line.push("…", HighlightStyle::default());
    }
    line
}

fn split(line: Inline, most: usize) -> Vec<Inline> {
    if line.text.len() <= most {
        return vec![line];
    }
    let Inline { text, styles, icons, links, chips } = line;
    let mut parts: Vec<Inline> = vec![];
    let mut starts = vec![];
    let mut at = 0;
    while at < text.len() {
        let end = text.floor_char_boundary(at + most);
        let part = &text[at..end];
        let end = match part.rfind([' ', '\n']) {
            Some(space) if end < text.len() && space > most / 2 => at + space + 1,
            _ => end,
        };
        starts.push(at);
        parts.push(Inline { text: text[at..end].into(), ..Inline::default() });
        at = end;
    }
    let spread = |range: Range<usize>, put: &mut dyn FnMut(usize, Range<usize>)| {
        let first = starts.partition_point(|start| *start <= range.start) - 1;
        for (ix, start) in starts.iter().enumerate().skip(first) {
            let end = starts.get(ix + 1).copied().unwrap_or(text.len());
            let (from, to) = (range.start.max(*start), range.end.min(end));
            if from >= to {
                break;
            }
            put(ix, from - start..to - start);
        }
    };
    for (range, style) in styles {
        spread(range, &mut |ix, range| parts[ix].styles.push((range, style)));
    }
    for (range, goal) in links {
        spread(range, &mut |ix, range| parts[ix].links.push((range, goal.clone())));
    }
    for (range, chip) in chips {
        spread(range, &mut |ix, range| parts[ix].chips.push((range, chip)));
    }
    for (at, icon) in icons {
        spread(at..at + 1, &mut |ix, range| parts[ix].icons.push((range.start, icon)));
    }
    parts
}

fn depth(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn italic(base: HighlightStyle) -> HighlightStyle {
    HighlightStyle { font_style: Some(FontStyle::Italic), ..base }
}

fn struck(base: HighlightStyle) -> HighlightStyle {
    let line = StrikethroughStyle { thickness: gpui::px(1.), color: None };
    HighlightStyle { strikethrough: Some(line), ..base }
}

fn note_name(name: &str) -> String {
    format!("user-content-fn-{}", name.to_lowercase())
}

fn raised_text(text: &str, up: bool) -> Option<String> {
    let signs = if up {
        "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾"
    } else {
        "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎"
    };
    let sign = |c| signs.chars().nth("0123456789+-=()".find(c)?);
    let short = !text.is_empty() && text.len() <= MOST_RAISED;
    text.chars().map(sign).collect::<Option<String>>().filter(|_| short)
}

fn change(line: &str) -> Option<HighlightStyle> {
    let (color, back) = match line.as_bytes().first()? {
        _ if line.starts_with("diff ") || line.starts_with("index ") => {
            (COLOR_SYNTAX_COMMENT, None)
        }
        b'@' => (COLOR_SYNTAX_KEYWORD, None),
        b'+' => (COLOR_SEMANTIC_VERIFIED, Some(fade(COLOR_SEMANTIC_VERIFIED, 0.12))),
        b'-' => (COLOR_SEMANTIC_FAULT, Some(fade(COLOR_SEMANTIC_FAULT, 0.12))),
        _ => return None,
    };
    let (color, background_color) = (Some(color.into()), back.map(Into::into));
    Some(HighlightStyle { color, background_color, ..HighlightStyle::default() })
}

fn brief(target: &str) -> String {
    let cut = target.floor_char_boundary(SHOWN_TARGET);
    if cut < target.len() { format!("{}…", &target[..cut]) } else { target.into() }
}

fn plain(text: &str) -> String {
    let joins = |c: char| matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}');
    let shown = text.chars().filter(|c| !is_deceptive(*c) || joins(*c));
    shown.collect::<String>().replace('\t', "    ")
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use tempfile::TempDir;

    use super::{super::super::inline::PAD, *};

    fn folder() -> (TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join("docs")).unwrap();
        for file in ["README.md", "docs/a b.md", "docs/x.rs", "docs/foto.png", "../clave.png"] {
            fs::write(repo.join(file), "x").unwrap();
        }
        (dir, Root::new(repo))
    }

    fn read_in(root: &Root, text: &str) -> Document {
        Document::read(text, &Place::new(root, Path::new("docs/guia.md"))).unwrap()
    }

    fn read(text: &str) -> Document {
        read_in(&Root::new("/no/existe"), text)
    }

    fn shown(text: &str) -> Vec<(String, String)> {
        let blocks = read(text).blocks.into_iter();
        blocks.flat_map(|block| block.into_pieces().into_iter().map(|p| (p.lead, p.text))).collect()
    }

    fn line(text: &str) -> Inline {
        read(text).blocks.remove(0).inline
    }

    fn shots(document: &Document) -> Vec<&Shot> {
        let shots = document.blocks.iter().filter_map(|block| match &block.kind {
            Kind::Pictures(shots) => Some(shots),
            _ => None,
        });
        shots.flatten().collect()
    }

    fn texts(document: &Document) -> Vec<&str> {
        document.blocks.iter().map(|block| block.inline.text.trim_matches(SLOT)).collect()
    }

    fn sound(document: &Document) {
        let mut last = 0;
        for (ix, block) in document.blocks.iter().enumerate() {
            let spot = &document.spots[ix];
            assert!(last <= spot.from.start && spot.from.start <= spot.from.end);
            last = spot.from.start;
            assert!(document.shared[ix] <= block.layers.len());
            let cells: &[Inline] = match &block.kind {
                Kind::Row(row) => &row.cells,
                _ => std::slice::from_ref(&block.inline),
            };
            for Inline { text, styles, links, icons, chips } in cells {
                assert!(text.len() <= 5 * LONG_TEXT);
                let mut last = 0;
                for (range, _) in styles {
                    assert!(last <= range.start && range.start < range.end);
                    assert!(text.get(range.clone()).is_some());
                    last = range.end;
                }
                assert!(chips.iter().all(|chip| styles.iter().any(|style| style.0 == chip.0)));
                assert!(links.iter().all(|(range, _)| text.get(range.clone()).is_some()));
                assert!(icons.iter().all(|(at, _)| text[*at..].starts_with(SLOT)));
            }
        }
    }

    #[test]
    fn every_part_of_a_document_is_told_apart() {
        let text = "# Uno\n\nUn **par**\nde *líneas*\\\ny ~~tres~~ `código`\n\n---\n\n> cita\n>\n> - dentro\n\n\
            1. a\n   - b\n   - [x] c\n2. d\n\n   más\n\n```rust\nfn a() {}\n```\n\n    sangrado\n";
        let blocks = read(text).blocks;
        let kinds: Vec<_> = blocks.iter().map(|block| &block.kind).collect();
        assert_eq!(kinds[0], &Kind::Title(1));
        assert_eq!(kinds[2], &Kind::Rule);
        assert!(matches!(kinds[kinds.len() - 1], Kind::Code { .. }));
        assert_eq!(blocks[3].layers, [Layer::Quote]);
        let shown = shown(text);
        let shown: Vec<_> = shown.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let expected = [
            ("", "Uno"),
            ("", "Un par de líneas\ny tres \u{2006}código"),
            ("> ", "cita"),
            ("> - ", "dentro"),
            ("1. ", "a"),
            ("   - ", "b"),
            ("   - [x] ", "c"),
            ("2. ", "d"),
            ("   ", "más"),
            ("", "fn a() {}"),
            ("", "sangrado"),
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn words_keep_their_look() {
        let Inline { text, styles, chips, .. } = line("a **b *c*** ~~d~~ `e`");
        assert_eq!(text, format!("a b c d {PAD}e"));
        let shown = &text;
        let looks: Vec<_> =
            styles.iter().map(|(range, style)| (&shown[range.clone()], style)).collect();
        assert!(matches!(looks[0], ("b ", s) if s.font_weight.is_some() && s.font_style.is_none()));
        assert!(matches!(looks[1], ("c", s) if s.font_weight.is_some() && s.font_style.is_some()));
        assert!(matches!(looks[2], ("d", s) if s.strikethrough.is_some()));
        assert!(matches!(looks[3], ("e", s) if s.color.is_some()));
        assert_eq!(&shown[chips[0].0.clone()], "e");
    }

    #[test]
    fn code_has_the_colors_of_its_language() {
        let Inline { text, styles, .. } = line("```rust\nfn a() {}\n```");
        assert_eq!(&text[styles[0].0.clone()], "fn");
        assert_eq!(styles[0].1.color, Some(COLOR_SYNTAX_KEYWORD.into()));
        assert!(line("```\nfn a() {}\n```").styles.is_empty());
    }

    #[test]
    fn long_code_is_cut_and_copied_whole() {
        let code: String = (0..100).map(|n| format!("let ñ{n} = {n};\n")).collect();
        let document = read(&format!("a\n\n```rust\n{code}```\n"));
        assert_eq!(document.blocks.len(), 4);
        for (block, spot) in document.blocks.iter().zip(&document.spots).skip(2) {
            let first = block.inline.text.lines().next().unwrap();
            let at = "a\n\n```rust\n".len() + code.find(first).unwrap();
            assert_eq!(spot.from.start, at);
        }
        let pieces = document.blocks.iter().skip(1).flat_map(|b| b.clone().into_pieces());
        let whole: Vec<_> = pieces.map(|piece| piece.text).collect();
        assert_eq!(whole.join("\n"), code.trim_end());
    }

    #[test]
    fn a_table_keeps_its_cells_and_sides() {
        let document = read("| a | b |\n|:-:|--:|\n| **1** | [x](https://x.example) |\n| 2 |\n");
        let rows: Vec<_> = document
            .blocks
            .iter()
            .map(|block| match &block.kind {
                Kind::Row(row) => row,
                kind => panic!("{kind:?}"),
            })
            .collect();
        assert_eq!(rows.iter().map(|row| row.head).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!(
            rows[0].columns.iter().map(|c| c.side).collect::<Vec<_>>(),
            [Side::Center, Side::Right]
        );
        assert_eq!((rows[1].cells[0].text.as_str(), rows[2].cells.len()), ("1", 2));
        assert_eq!(rows[1].cells[1].links.len(), 1);
        assert_eq!((rows[2].ends.last, document.pieces), (true, 6));
        let wide = format!("|{}\n|{}\n", "a|".repeat(200), "-|".repeat(200));
        let Kind::Row(row) = &read(&wide).blocks[0].kind else { panic!() };
        assert_eq!((row.cells.len(), row.columns.len()), (MAX_COLUMNS, MAX_COLUMNS));
    }

    #[test]
    fn html_is_only_text() {
        let text = "<!-- nota -->\n\n<script>\nalert(1)\n</script>\n\nuno<br>dos <b>tres</b> <x>y</x><!-- x -->\n";
        let blocks = read(text).blocks;
        assert_eq!(blocks[0].kind, Kind::Html);
        assert_eq!(blocks[0].inline.text, "<script>\nalert(1)\n</script>");
        assert_eq!(blocks[1].inline.text, "uno\ndos tres <x>y</x>");
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn links_never_leave_the_folder() {
        let (_dir, root) = folder();
        let goal = |target: &str| {
            let links = read_in(&root, &format!("[a](<{target}>)")).blocks.remove(0).inline.links;
            links.into_iter().next().map(|(_, goal)| goal)
        };
        let path = |name: &str, lines| {
            Some(Goal::Path { path: root.path().join(name), folder: false, lines })
        };
        assert_eq!(goal("x.rs"), path("docs/x.rs", None));
        assert_eq!(goal("x.rs#L3"), path("docs/x.rs", Some(3..=3)));
        assert_eq!(goal("no.rs#L3"), path("docs/no.rs", Some(3..=3)));
        assert_eq!(goal("../README.md"), path("README.md", None));
        assert_eq!(goal("/README.md"), path("README.md", None));
        assert_eq!(goal("a%20b.md"), path("docs/a b.md", None));
        assert_eq!(goal("foto.png?raw=true"), path("docs/foto.png", None));
        let section = Goal::Section {
            path: Some(root.path().join("README.md")),
            name: "instalación".into(),
        };
        assert_eq!(goal("../README.md#instalaci%C3%B3n"), Some(section));
        assert_eq!(goal("#Uso"), Some(Goal::Section { path: None, name: "uso".into() }));
        assert_eq!(goal("https://a.example"), Some(Goal::Web("https://a.example".into())));
        for bad in [
            "../../clave.png",
            "/../clave.png",
            "%2e%2e/%2e%2e/clave.png",
            "..%2f..%2fclave.png",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:a@b.example",
            "vscode://x/y",
        ] {
            assert_eq!(goal(bad), None, "{bad}");
        }
        assert_eq!(read("<a@b.example>").blocks[0].inline.text, "a@b.example");
        assert_eq!(read("[a](mailto:x)").blocks[0].inline.text, "a (mailto:x)");
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_does_not_open_the_way_out() {
        use std::os::unix::fs::symlink;

        let (dir, root) = folder();
        symlink(dir.path(), root.path().join("docs/fuera")).unwrap();
        symlink(dir.path().join("clave.png"), root.path().join("docs/clave.png")).unwrap();
        symlink(root.path().join("docs/foto.png"), root.path().join("docs/otra.png")).unwrap();
        let text = "[a](fuera/clave.png) [b](fuera/nueva.md) ![c](clave.png) ![d](fuera/clave.png)";
        let blocks = read_in(&root, text).blocks;
        assert_eq!((blocks.len(), blocks[0].inline.links.len()), (1, 0));
        let blocks = read_in(&root, "![d](otra.png)").blocks;
        let Kind::Pictures(shots) = &blocks[0].kind else { panic!() };
        assert_eq!(shots[0].path, root.path().join("docs/otra.png"));
        let text = "<img src=fuera/clave.png alt=c> <img src=clave.png alt=d>";
        let document = read_in(&root, text);
        assert_eq!(texts(&document), ["c (fuera/clave.png) d (clave.png)"]);
        assert!(document.blocks[0].inline.links.is_empty());
    }

    #[test]
    fn pictures_of_the_folder_are_shown_and_those_of_the_web_linked() {
        let (_dir, root) = folder();
        let text = "antes ![una foto](foto.png) después ![web](https://a.example/x.png)";
        let blocks = read_in(&root, text).blocks;
        let Kind::Pictures(shots) = &blocks[1].kind else { panic!() };
        assert_eq!(shots[0].path, root.path().join("docs/foto.png"));
        assert_eq!((shots[0].alt.as_str(), &shots[0].goal), ("una foto", &None));
        assert_eq!(blocks[2].inline.text, "después web");
        assert_eq!(blocks[2].inline.links[0].1, Goal::Web("https://a.example/x.png".into()));
        let badge = read_in(&root, "[![ci](https://a.example/b.svg)](https://a.example/ci)").blocks;
        assert_eq!(badge[0].inline.text, "ci");
        assert_eq!(badge[0].inline.links.len(), 1);
        let linked = read_in(&root, "[ver ![x](foto.png) más](x.rs)").blocks;
        assert_eq!((linked[0].inline.links.len(), linked[2].inline.links.len()), (1, 1));
        assert_eq!(read_in(&root, "![x](no.png)").blocks[0].inline.text.trim_matches(SLOT), "x");
    }

    #[test]
    fn pictures_written_as_html_are_shown() {
        let (_dir, root) = folder();
        let photo = root.path().join("docs/foto.png");
        for text in [
            r#"<img src="foto.png" alt="x">"#,
            "<IMG SRC='foto.png' ALT='x'/>",
            "<img alt=x src=foto.png>",
            "<img\n  alt=\"&#120;\"\n  src=\"fo&#116;o.png\"\n/>",
            "<p align=\"center\">\n  <img src=\"foto.png\" alt=\"x\">\n</p>",
            "<div>\n\n<img src=\"foto.png\" alt=\"x\">\n\n<br>\n\n</div>",
            "<picture>\n<source srcset=\"no.png\">\n<img src=\"foto.png\" alt=\"x\">\n</picture>",
            "<!-- a --><img src=\"/docs/foto.png\" alt=\"x\">",
        ] {
            let document = read_in(&root, text);
            assert_eq!(document.blocks.len(), 1, "{text}");
            let [Shot { path, alt, size: [None, None], goal: None }] = shots(&document)[..] else {
                panic!("{text} {:?}", document.blocks)
            };
            assert_eq!((path, alt.as_str()), (&photo, "x"), "{text}");
        }
        let document = read_in(&root, "uno <img src=foto.png> dos\n\n> - <img src=foto.png>");
        assert_eq!(texts(&document), ["uno", "", "dos", ""]);
        assert_eq!((shots(&document).len(), document.blocks[3].layers.len()), (2, 2));
        assert_eq!(document.blocks[1].pieces(), 0);
        let document = read_in(&root, "# <img src=foto.png> Título");
        assert_eq!((shots(&document).len(), document.section("título")), (1, Some(1)));
    }

    #[test]
    fn pictures_in_a_row_stay_together() {
        let (_dir, root) = folder();
        let count = |text: &str| {
            let document = read_in(&root, text);
            let counts = document.blocks.iter().map(|block| match &block.kind {
                Kind::Pictures(shots) => shots.len(),
                _ => 0,
            });
            counts.collect::<Vec<_>>()
        };
        assert_eq!(count("![x](foto.png)\n<img src=foto.png> <img src=foto.png>"), [3]);
        assert_eq!(count("<p>\n<img src=foto.png>\n<img src=foto.png></p>"), [2]);
        assert_eq!(count("<p><img src=foto.png><br><img src=foto.png></p>"), [1, 1]);
        assert_eq!(count("<img src=foto.png> a <img src=foto.png>"), [1, 0, 1]);
        assert_eq!(count("![x](foto.png)\n\n![x](foto.png)"), [1, 1]);
        assert_eq!(count(&"<img src=foto.png> ".repeat(MAX_SHOTS + 1)), [MAX_SHOTS, 1]);
    }

    #[test]
    fn a_picture_takes_the_size_it_asks_for() {
        let (_dir, root) = folder();
        let size = |attributes: &str| {
            let document = read_in(&root, &format!("<img src=foto.png {attributes}>"));
            shots(&document)[0].size
        };
        let (pixels, share) = (|n| Some(Length::Pixels(n)), |n| Some(Length::Share(n)));
        assert_eq!(size("width=\"100%\""), [share(1.), None]);
        assert_eq!(size("width=250 height='80px'"), [pixels(250.), pixels(80.)]);
        assert_eq!(size("height=80.5"), [None, pixels(80.5)]);
        assert_eq!(size("width=900%"), [share(1.), None]);
        for odd in ["width=0", "width=-5", "width=nan", "width=inf", "width=9e9", "width=10em"] {
            assert_eq!(size(odd), [None, None], "{odd}");
        }
    }

    #[test]
    fn a_picture_inside_a_link_leads_where_the_link_does() {
        let (_dir, root) = folder();
        let web = Goal::Web("https://a.example".into());
        for text in [
            "[![x](foto.png)](https://a.example)",
            "<a href=\"https://a.example\"><img src=\"foto.png\"></a>",
            "<p>\n<a href='https://a.example'>\n<img src=foto.png>\n</a>\n</p>",
        ] {
            let document = read_in(&root, text);
            assert_eq!(document.blocks.len(), 1, "{text}");
            assert_eq!(shots(&document)[0].goal, Some(web.clone()), "{text}");
        }
        let document = read_in(&root, "[![x](foto.png)](x.rs)");
        assert_eq!(document.blocks.len(), 1);
        let document = read_in(&root, "<a href=\"javascript:x\"><img src=\"foto.png\"></a>");
        assert_eq!(shots(&document)[0].goal, None);
    }

    #[test]
    fn html_pictures_follow_the_rules_of_the_rest() {
        let (_dir, root) = folder();
        for bad in [
            "../../clave.png",
            "/../clave.png",
            "%2e%2e/%2e%2e/clave.png",
            "..&#47;../clave.png",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
            "javascript:alert(1)",
            "//a.example/x.png",
            "",
        ] {
            let document = read_in(&root, &format!("<img src=\"{bad}\" alt=\"nada\">"));
            assert!(shots(&document).is_empty(), "{bad}");
            assert!(document.blocks[0].inline.links.is_empty(), "{bad}");
            assert!(document.blocks[0].inline.text.starts_with("nada"), "{bad}");
        }
        let document = read_in(&root, "<img src=\"https://a.example/x.png\" alt=\"web\">");
        assert_eq!(texts(&document), ["web"]);
        let goal = &document.blocks[0].inline.links[0].1;
        assert_eq!(goal, &Goal::Web("https://a.example/x.png".into()));
        assert_eq!(texts(&read_in(&root, "<img src=\"no.png\" alt=\"un gato\">")), ["un gato"]);
        let long = format!("<img src=\"data:{}\">", "A".repeat(90_000));
        assert!(read(&long).blocks[0].inline.text.len() < 3 * SHOWN_TARGET);
        let cell = read_in(&root, "| a |\n|---|\n| <img src=foto.png alt=x> |");
        let Kind::Row(row) = &cell.blocks[1].kind else { panic!() };
        assert_eq!((cell.blocks.len(), row.cells[0].links.len()), (2, 1));
    }

    #[test]
    fn html_that_only_places_is_not_seen() {
        let text = "<div align=\"center\">\n\n**a** [b](#b)\n\n</div>\n\nc\n\n\
            <p align=right>d &amp; <a href=\"https://a.example/\">a.example</a><br>\n e</p>\n\n\
            <center>\n\n- f\n\n</center>\n\n<sub>g</sub>\n\nh<sub>2</sub>\n\n<a name=\"i\"></a>\n\nj";
        let document = read(text);
        assert_eq!(texts(&document), ["a b", "c", "d & a.example\ne", "f", "g", "h₂", "j"]);
        let sides: Vec<_> = document.blocks.iter().map(|block| block.side).collect();
        use Side::*;
        assert_eq!(sides, [Center, Left, Right, Center, Left, Left, Left]);
        assert_eq!(
            (&document.blocks[4].kind, &document.blocks[5].kind),
            (&Kind::Small, &Kind::Text)
        );
        assert_eq!(document.blocks[2].inline.links.len(), 1);
        assert_eq!(document.section("i"), Some(6));
        let nested = "> <div align=center>\n>\n> a\n\nb\n\n</div>\n\n<p align=center>\n\nc";
        let document = read(nested);
        let sides: Vec<_> = document.blocks.iter().map(|block| block.side).collect();
        assert_eq!(sides, [Center, Left, Left]);
    }

    #[test]
    fn html_left_open_ends_with_its_block() {
        let document = read("<a href=\"https://a.example\">uno\n\ndos **tres <b**\n\n<sub>a\n\nb");
        assert_eq!(document.blocks[0].inline.links.len(), 1);
        assert!(document.blocks[1].inline.links.is_empty());
        assert_eq!(document.blocks.last().unwrap().kind, Kind::Text);
        let mixed = read("**a <a href=\"https://a.example\">b** c</a> d");
        let Inline { text, styles, .. } = &mixed.blocks[0].inline;
        assert!(text.starts_with("a b c") && text.ends_with(" d"));
        assert!(styles.iter().all(|(range, style)| range.end < 4 || style.font_weight.is_none()));
    }

    #[test]
    fn what_could_run_stays_as_text() {
        let (_dir, root) = folder();
        for text in [
            "<script>\nlet a = '<img src=foto.png>';\n</script>",
            "<style>\n<img src=foto.png>\n</style>",
            "<iframe src=\"foto.png\"></iframe>",
            "<form action=\"https://a.example\">\n<input name=\"a\">\n</form>",
            "<object data=\"foto.png\">\n</object>",
        ] {
            let document = read_in(&root, text);
            assert_eq!(document.blocks.len(), 1, "{text}");
            assert_eq!(document.blocks[0].kind, Kind::Html, "{text}");
            assert_eq!(document.blocks[0].inline.text, text);
        }
        let mixed = "<div>\n<script>\na\n</script>\n<img src=foto.png onerror=b()>\n</div>";
        let document = read_in(&root, mixed);
        assert_eq!(texts(&document), ["<script>\na\n</script>", ""]);
        assert_eq!(shots(&document).len(), 1);
    }

    #[test]
    fn a_picture_keeps_its_place_in_the_source() {
        let (_dir, root) = folder();
        let text = "a\n\n> <p>\n> <img src=foto.png>\n> b\n> </p>\n\n<div>\n\n![c](foto.png)\n\n</div>\n\nd";
        let document = read_in(&root, text);
        sound(&document);
        let block = |word: &str| document.block_at(text.find(word).unwrap());
        assert_eq!([block("a"), block("<img"), block("b\n"), block("![c")], [0, 1, 2, 3]);
        assert_eq!(document.block_at(text.len()), 4);
    }

    #[test]
    fn notices_are_told_by_their_kind() {
        let text = "> [!WARNING]\n> uno\n>\n> dos\n\n> [!nota]\n> tres\n\n- > [!TIP]\n  > a";
        let blocks = read(text).blocks;
        let notice = |notice, first| Layer::Notice { notice, first };
        assert_eq!(blocks[0].layers, [notice(Notice::Warning, true)]);
        assert_eq!(blocks[1].layers, [notice(Notice::Warning, false)]);
        assert_eq!(blocks[2].layers, [Layer::Quote]);
        let leads: Vec<_> = shown(text).into_iter().map(|(lead, _)| lead).collect();
        assert_eq!(leads, ["> [!WARNING]\n> ", "> ", "> ", "- > [!TIP]\n  > "]);
    }

    #[test]
    fn a_note_leads_to_its_text() {
        let document = read("a[^1] b[^Una]\n\n[^1]: uno\n\n[^Una]: dos\n");
        let Inline { text, links, .. } = &document.blocks[0].inline;
        assert_eq!(text, "a¹ b[Una]");
        let found = links.iter().map(|(_, goal)| match goal {
            Goal::Section { path: None, name } => document.section(name),
            goal => panic!("{goal:?}"),
        });
        assert_eq!(found.collect::<Vec<_>>(), [Some(1), Some(2)]);
    }

    #[test]
    fn html_that_gives_a_look_is_followed() {
        let text =
            "<b>a</b> <i>b</i> <s>c</s> <kbd>Ctrl</kbd>+<code>d</code> e<sup>2</sup><sub>x</sub>";
        let Inline { text, styles, chips, .. } = line(text);
        assert_eq!(text.replace(PAD, ""), "a b c Ctrl+d e²x");
        let shown: Vec<_> = chips.iter().map(|(at, chip)| (&text[at.clone()], *chip)).collect();
        assert_eq!(shown, [("Ctrl", Chip::Key), ("d", Chip::Code)]);
        assert_eq!(styles.len(), 5);
        let text = "<details>\n<summary>Más <b>cosas</b></summary>\n\n**x**\n\n</details>\n\n\
            <h1 align=\"center\">Título\n</h1>\n\n<hr>\n\ny";
        let document = read(text);
        assert_eq!(texts(&document), ["Más cosas", "x", "Título", "", "y"]);
        assert_eq!(document.blocks[0].inline.icons, [(0, "chevron")]);
        assert_eq!(
            (&document.blocks[2].kind, document.blocks[2].side),
            (&Kind::Title(1), Side::Center)
        );
        assert_eq!((document.section("título"), &document.blocks[3].kind), (Some(2), &Kind::Rule));
    }

    #[test]
    fn an_address_is_only_written_when_the_text_poses_as_another() {
        let text = |text: &str| line(text).text;
        assert_eq!(text("[ver](https://a.example/x)"), "ver");
        assert_eq!(text("[b.example](https://a.example/x)"), "b.example (https://a.example/x)");
        assert_eq!(
            text("<a href='https://a.example/x'>https://b.example</a>"),
            "https://b.example (https://a.example/x)"
        );
    }

    #[test]
    fn a_change_is_told_by_its_color() {
        let Inline { text, styles, .. } = line("```diff\n@@ -1 +1 @@\n a\n-b\n+c\n```");
        let shown: Vec<_> = styles.iter().map(|(at, _)| &text[at.clone()]).collect();
        assert_eq!(shown, ["@@ -1 +1 @@", "-b", "+c"]);
        assert_ne!(styles[1].1.background_color, styles[2].1.background_color);
        assert!(line("```\n-b\n```").styles.is_empty());
    }

    #[test]
    fn a_column_is_as_wide_as_what_it_has() {
        let blocks = read("| a | bb cc |\n|---|---|\n| ddd<br>e | f |").blocks;
        let Kind::Row(row) = &blocks[0].kind else { panic!() };
        let widths = row.columns.iter().map(|c| ((c.least * 10.).round(), (c.most * 10.).round()));
        assert_eq!(widths.collect::<Vec<_>>(), [(18., 18.), (12., 30.)]);
    }

    #[test]
    fn a_section_is_found_by_its_name() {
        let document = read("# Uso básico: ¡ya!\n\na\n\n## Uso\n\n## Uso\n\n### `cargo` y_más\n");
        assert_eq!(document.section("uso-básico-ya"), Some(0));
        assert_eq!(document.section("uso"), Some(2));
        assert_eq!(document.section("uso-1"), Some(3));
        assert_eq!(document.section("cargo-y_más"), Some(4));
        assert_eq!((document.section("nada"), document.section("top")), (None, Some(0)));
    }

    #[test]
    fn a_place_of_the_source_leads_to_its_block() {
        let text = "# a\n\nuno\ndos\n\n- b\n- c\n\n| t |\n|---|\n| x |\n";
        let document = read(text);
        let block = |word: &str| document.block_at(text.find(word).unwrap());
        assert_eq!([block("a"), block("dos"), block("b"), block("c")], [0, 1, 2, 3]);
        assert_eq!([block("t |"), block("x |"), document.block_at(9999)], [4, 5, 5]);
        assert_eq!(read("").block_at(5), 0);
    }

    #[test]
    fn an_edit_only_changes_its_blocks() {
        let (old, new) = (read("a\n\nb\n\nc\n\nd"), read("a\n\nb2\n\nx\n\nc\n\nd"));
        assert_eq!(new.same(&old), (1, 2));
        assert_eq!(new.same(&new), (5, 0));
        assert_eq!(read("a\n\na").same(&read("a\n\na\n\na")), (2, 0));
        assert_eq!(read("").same(&old), (0, 0));
    }

    #[test]
    fn metadata_is_shown_as_code() {
        let blocks = read("---\nname: x\n---\n\n# a\n").blocks;
        assert_eq!(blocks[0].inline.text, "name: x");
        assert!(matches!(blocks[0].kind, Kind::Code { .. }));
        assert_eq!(read("a\n\n---\n\nb\n\n---\n").blocks[1].kind, Kind::Rule);
    }

    #[test]
    fn no_text_makes_it_panic() {
        let parts = [
            "# ",
            "ñ",
            "日本",
            "🚀",
            "**",
            "*",
            "_",
            "~~",
            "`",
            "```",
            "```rust\n",
            "\n",
            "\n\n",
            "> ",
            "- ",
            "1. ",
            "- [ ] ",
            "|",
            "|-|",
            "|---|:-:|\n",
            "[",
            "](",
            ")",
            "![",
            "<b>",
            "<!--",
            "-->",
            "<img src=a.png alt='x'>",
            "<IMG src=\"",
            "<img",
            "<div align=center>",
            "</div>",
            "<p>",
            "</p>",
            "<a href=\"https://x.example\">",
            "</a>",
            "<sub>",
            "<h2>",
            "</h2>",
            "<summary>",
            "</summary>",
            "<kbd>",
            "</kbd>",
            "<hr>",
            "<b>",
            "</b>",
            "2",
            "> [!TIP]\n",
            "```diff\n+",
            "</sub>",
            "<script>",
            "</script>",
            "'",
            "\"",
            "<br>",
            "    ",
            "\t",
            "\r\n",
            "\u{0}",
            "\u{202e}",
            "[^1]",
            "[^1]: ",
            "---\n",
            "a.md",
            "#",
            "https://x.example",
            "\\",
            "&amp;",
            "\u{2007}",
            " ",
            "<",
            ">",
            "é\u{301}",
            "fn a() {}",
        ];
        let mut seed = 7_u64;
        let mut next = |most: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % most as u64) as usize
        };
        let place = Place::new(&Root::new("/no/existe"), Path::new("a.md"));
        for _ in 0..3000 {
            let text: String = (0..next(40)).map(|_| parts[next(parts.len())]).collect();
            sound(&Document::read(&text, &place).unwrap());
        }
    }

    #[test]
    fn deep_or_long_texts_stay_within_bounds() {
        for text in [
            "> ".repeat(50_000) + "a",
            "- ".repeat(50_000) + "a",
            "*".repeat(100_000) + "a",
            "[".repeat(100_000),
            "![".repeat(50_000),
            "`".repeat(100_000),
            "ñ".repeat(500_000),
            "**a** ".repeat(50_000),
            format!("```rust\n{}\n```", "ñ".repeat(500_000)),
            "[a](https://a.example) ".repeat(20_000),
            "<a ".repeat(50_000),
            "<img ".repeat(50_000),
            "<img src=a.png>".repeat(20_000),
            "<p>".to_owned() + &"<img src='a".repeat(50_000),
            "<p>".to_owned() + &"<img src=a.png>\n".repeat(20_000),
            "<div>".repeat(50_000) + &"</p>".repeat(50_000),
            "<p>\n".to_owned() + &"<script>".repeat(50_000),
            "<p>\n".to_owned() + &"<b ".repeat(50_000),
            "<p>\n".to_owned() + &"<a href=b><sub>c".repeat(30_000),
            format!("<img src=\"{}\">", "a".repeat(500_000)),
            format!("<p>\n<img {}>", "a=b ".repeat(200_000)),
        ] {
            let start = Instant::now();
            let document = read(&text);
            sound(&document);
            assert!(document.blocks.iter().all(|block| block.layers.len() <= MAX_LAYERS));
            assert!(start.elapsed().as_secs() < 20, "{}", &text[..8]);
        }
        let place = Place::new(&Root::new("/no/existe"), Path::new("a.md"));
        assert!(Document::read(&"a".repeat(MAX_BYTES + 1), &place).is_none());
        let table =
            format!("|{}\n|{}\n{}", "a|".repeat(900), "-|".repeat(900), "|\n".repeat(400_000));
        assert!(Document::read(&table, &place).is_none_or(|d| d.blocks.len() <= MAX_BLOCKS));
    }

    #[test]
    #[ignore = "mide"]
    fn how_long_it_takes() {
        let part = "## Título con `código`\n\nUn párrafo con **negrita**, *cursiva* y [un enlace](x.rs) \
            que sigue un poco más.\n\n- uno\n- dos\n  - tres\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
            ```rust\nfn a() -> u32 { let x = \"texto\"; 1 }\n// nota\n```\n\n";
        let place = Place::new(&Root::new("/tmp"), Path::new("a.md"));
        for size in [100 * 1024, 1024 * 1024, MAX_BYTES] {
            let text = part.repeat(size / part.len());
            let start = Instant::now();
            let document = Document::read(&text, &place).unwrap();
            let read = start.elapsed();
            let start = Instant::now();
            document.same(&document);
            let (same, blocks) = (start.elapsed(), document.blocks.len());
            let start = Instant::now();
            drop(document);
            println!(
                "{size}: {blocks} bloques, leer {read:?}, comparar {same:?}, soltar {:?}",
                start.elapsed()
            );
        }
    }
}
