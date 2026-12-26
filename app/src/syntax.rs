mod langs;

use std::{collections::HashSet, ops::Range, path::Path, sync::LazyLock};

use langs::{GRAMMARS, Grammar, Quote, Shape, TAG_QUOTES};

const LONG: usize = 5000;
const DEEP: usize = 24;
const DEFINERS: [&str; 11] = [
    "fn",
    "def",
    "function",
    "func",
    "class",
    "struct",
    "enum",
    "trait",
    "interface",
    "type",
    "record",
];
const VALUES: [&str; 6] = ["this", "super", "true", "false", "null", "undefined"];
const LOOSE: [&str; 8] = ["get", "set", "from", "of", "as", "type", "is", "match"];

static WORDS: LazyLock<Vec<HashSet<&str>>> = LazyLock::new(|| {
    GRAMMARS.iter().map(|g| g.words.iter().flat_map(|all| all.split(' ')).collect()).collect()
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Keyword,
    Function,
    String,
    Number,
    Comment,
}

pub type Spans = Vec<(Range<u32>, Tint)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lang(usize);

impl Lang {
    pub fn of(path: &Path, first: &str) -> Option<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let known = |g: &Grammar| g.files.split(' ').any(|file| file == name);
        let file = GRAMMARS.iter().position(known).filter(|_| !name.is_empty()).map(Self);
        let ending = || Self::known(name.rsplit_once('.')?.1);
        file.or_else(ending).or_else(|| Self::opening(first))
    }

    pub fn is_markdown(path: &Path) -> bool {
        Self::of(path, "").is_some_and(|lang| matches!(lang.grammar().shape, Shape::Markdown))
    }

    pub fn labelled(label: &str, first: &str) -> Option<Self> {
        let label = label.trim().trim_start_matches(['{', '.']);
        let word = label.split([' ', ',', '{', '}']).next().unwrap_or_default();
        Self::known(&word.to_lowercase()).or_else(|| Self::of(Path::new(word), first))
    }

    pub fn opening(first: &str) -> Option<Self> {
        let first = first.trim_start_matches('\u{feff}');
        if let Some(order) = first.strip_prefix("#!") {
            let mut words = order.split_whitespace();
            let program = words.next()?.rsplit('/').next()?;
            let mut asked = words.filter(|word| !word.starts_with('-') && !word.contains('='));
            let program = if program == "env" { asked.next()? } else { program };
            return Self::known(program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'));
        }
        let page = ["<!doctype html", "<html", "<?xml"];
        let start = first.get(..14.min(first.len()))?.to_lowercase();
        page.iter().any(|tag| start.starts_with(tag)).then(|| Self::known("html"))?
    }

    fn known(name: &str) -> Option<Self> {
        let named = |g: &Grammar| g.names.split(' ').any(|known| known == name);
        GRAMMARS.iter().position(named).map(Self)
    }

    fn grammar(self) -> &'static Grammar {
        &GRAMMARS[self.0]
    }

    fn reserves(self, word: &str) -> bool {
        match self.grammar().any_case {
            true => WORDS[self.0].contains(word.to_ascii_lowercase().as_str()),
            false => WORDS[self.0].contains(word),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Until {
    Tag(&'static str),
    Fence(u8, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    Comment(u16),
    Text(&'static Quote),
    Raw(usize),
    Heredoc(Box<str>),
    Indented(usize),
    Hole { open: u8, close: u8, deep: u16 },
    Markup,
    Tag { closing: bool, inner: Option<(Lang, &'static str)> },
    Embed(Option<Lang>, Until),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    lang: Lang,
    modes: Vec<Mode>,
}

struct Scan<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    end: usize,
    out: &'a mut Spans,
    last: u8,
    operand: bool,
    defines: bool,
    value: bool,
    next: Option<Mode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remark {
    Line(&'static str),
    Block(&'static str, &'static str),
}

pub struct Here {
    pub inside: bool,
    lang: Option<Lang>,
}

impl Here {
    pub fn plain() -> Self {
        Self { inside: false, lang: None }
    }

    pub fn has_quote(&self, quote: char) -> bool {
        let quotes = self.lang.map_or(&[][..], |lang| lang.grammar().quotes);
        quotes.iter().any(|own| own.open.len() == 1 && own.open.starts_with(quote))
    }

    pub fn takes_prefix(&self, word: &str) -> bool {
        let prefixes = self.lang.map_or("", |lang| lang.grammar().prefixes);
        prefixes.split(' ').any(|own| own.eq_ignore_ascii_case(word))
    }
}

impl State {
    pub fn here(mut self, before: &str) -> Here {
        let mut spans = vec![];
        self.paint(&format!("{before}x"), &mut spans);
        let inside = spans.last().is_some_and(|(range, tint)| {
            range.end as usize > before.len() && matches!(tint, Tint::String | Tint::Comment)
        });
        Here { inside, lang: self.lang() }
    }

    pub fn remark(&self) -> Option<Remark> {
        let grammar = self.lang()?.grammar();
        let line = grammar.line.first().map(|mark| Remark::Line(mark));
        match self.modes.last() {
            Some(Mode::Markup) => Some(Remark::Block("{/*", "*/}")),
            Some(Mode::Comment(_) | Mode::Tag { .. }) => line,
            _ => line.or(grammar.block.map(|(open, close)| Remark::Block(open, close))),
        }
    }

    pub fn new(lang: Lang) -> Self {
        Self { lang, modes: vec![] }
    }

    pub fn paint(&mut self, text: &str, out: &mut Spans) {
        if text.len() > LONG {
            let block = self.lang().and_then(|lang| lang.grammar().block);
            let closes = block.is_some_and(|(_, close)| text.contains(close));
            self.modes.pop_if(|mode| closes && matches!(mode, Mode::Comment(_)));
            return;
        }
        if self.whole_line(text, out) {
            return;
        }
        let bytes = text.as_bytes();
        let mut s = Scan {
            text,
            bytes,
            at: 0,
            end: text.len(),
            out,
            last: 0,
            operand: false,
            defines: false,
            value: false,
            next: None,
        };
        loop {
            let embed = self.embed();
            let close = embed.and_then(|(ix, tag)| Some((ix, s.find(tag)?)));
            s.end = close.map_or(text.len(), |(_, at)| at);
            while s.at < s.end && (embed.is_some() || self.embed().is_none()) {
                self.step(&mut s);
            }
            match close {
                Some((ix, _)) => self.modes.truncate(ix),
                None if s.at >= text.len() => break,
                None => {}
            }
        }
        if let Some(Mode::Text(quote)) = self.modes.last() {
            let slashes = bytes.iter().rev().take_while(|b| **b == b'\\').count();
            if !quote.multi && !(quote.escapes && slashes % 2 == 1) {
                self.modes.pop();
            }
        }
        if let Some(next) = s.next {
            self.push(next);
        }
    }

    fn push(&mut self, mode: Mode) {
        if self.modes.len() >= DEEP {
            self.modes.clear();
        }
        self.modes.push(mode);
    }

    fn lang(&self) -> Option<Lang> {
        let inner = self.modes.iter().rev().find_map(|mode| match mode {
            Mode::Embed(lang, _) => Some(*lang),
            _ => None,
        });
        inner.unwrap_or(Some(self.lang))
    }

    fn embed(&self) -> Option<(usize, &'static str)> {
        self.modes.iter().enumerate().find_map(|(ix, mode)| match mode {
            Mode::Embed(_, Until::Tag(tag)) => Some((ix, *tag)),
            _ => None,
        })
    }

    fn whole_line(&mut self, text: &str, out: &mut Spans) -> bool {
        let start = text.trim_start();
        let mut all = |tint| {
            if !text.is_empty() {
                out.push((0..text.len() as u32, tint));
            }
            true
        };
        for ix in 0..self.modes.len() {
            if let Mode::Embed(_, Until::Fence(mark, n)) = self.modes[ix] {
                let run = start.bytes().take_while(|b| *b == mark).count();
                if run >= n && start[run..].trim().is_empty() {
                    self.modes.truncate(ix);
                    return all(Tint::Comment);
                }
            }
        }
        match self.modes.last() {
            Some(Mode::Heredoc(word)) => {
                if start.trim_end() == &**word {
                    self.modes.pop();
                }
                all(Tint::String)
            }
            Some(Mode::Indented(than)) => {
                if start.is_empty() || text.len() - start.len() > *than {
                    return all(Tint::String);
                }
                self.modes.pop();
                false
            }
            _ => false,
        }
    }

    fn step(&mut self, s: &mut Scan) {
        match self.modes.last() {
            None | Some(Mode::Hole { .. } | Mode::Embed(..)) => self.code(s),
            Some(Mode::Comment(deep)) => {
                let deep = *deep;
                self.comment(s, deep);
            }
            Some(Mode::Text(quote)) => {
                let quote = *quote;
                self.string(s, quote);
            }
            Some(Mode::Raw(hashes)) => {
                let close = |at: &usize| {
                    let tail = &s.bytes[*at..s.end];
                    tail[0] == b'"'
                        && tail[1..].iter().take_while(|b| **b == b'#').count() >= *hashes
                };
                let found = (s.at..s.end).find(close);
                let to = found.map_or(s.end, |at| at + 1 + hashes);
                if found.is_some() {
                    self.modes.pop();
                }
                s.take(to, Tint::String);
                s.operand = true;
            }
            Some(Mode::Heredoc(_) | Mode::Indented(_)) => s.take(s.end, Tint::String),
            Some(Mode::Markup) => self.markup(s),
            Some(Mode::Tag { .. }) => self.tag(s),
        }
    }

    fn comment(&mut self, s: &mut Scan, mut deep: u16) {
        let grammar = self.lang().unwrap_or(self.lang).grammar();
        let (open, close) = grammar.block.unwrap_or(("\0", "\0"));
        let mut at = s.at;
        while at < s.end {
            if s.has(at, close) {
                at += close.len();
                deep -= 1;
                if deep == 0 {
                    self.modes.pop();
                    return s.take(at, Tint::Comment);
                }
            } else if grammar.nests && s.has(at, open) {
                at += open.len();
                deep = deep.saturating_add(1);
            } else {
                at += 1;
            }
        }
        if let Some(Mode::Comment(known)) = self.modes.last_mut() {
            *known = deep;
        }
        s.take(s.end, Tint::Comment);
    }

    fn string(&mut self, s: &mut Scan, quote: &'static Quote) {
        let shell = self.lang().is_some_and(|lang| lang.grammar().shape == Shape::Shell);
        let mut at = s.at;
        while at < s.end {
            let doubled = s.has(at, quote.close) && s.has(at + 1, quote.close);
            let skips = if quote.escapes { s.bytes[at] == b'\\' } else { doubled };
            if skips {
                at += 2;
            } else if s.has(at, quote.close) {
                self.modes.pop();
                s.take(at + quote.close.len(), Tint::String);
                (s.operand, s.last) = (true, b'"');
                return;
            } else if let Some((mark, open, close)) = quote.hole
                && s.has(at, mark)
            {
                self.push(Mode::Hole { open, close, deep: 1 });
                s.take(at + mark.len(), Tint::String);
                s.operand = false;
                return;
            } else if shell && quote.escapes && s.bytes[at] == b'$' && s.variable(at) > at + 1 {
                s.take(at, Tint::String);
                return s.take(s.variable(at), Tint::Function);
            } else {
                at += 1;
            }
        }
        s.take(s.end, Tint::String);
    }

    fn code(&mut self, s: &mut Scan) {
        let Some(lang) = self.lang() else {
            s.at = s.end;
            return;
        };
        let g = lang.grammar();
        match g.shape {
            Shape::Markdown => return self.markdown(s),
            Shape::Markup => return self.markup(s),
            _ => {}
        }
        if s.bytes[s.at].is_ascii_whitespace() {
            s.at = s.after(s.at, |b| b.is_ascii_whitespace());
            return;
        }
        let defines = std::mem::take(&mut s.defines);
        self.token(s, lang, g, defines);
        s.last = s.bytes[s.at - 1];
    }

    fn token(&mut self, s: &mut Scan, lang: Lang, g: &'static Grammar, defines: bool) {
        let (at, c) = (s.at, s.bytes[s.at]);
        let spaced = at == 0 || matches!(s.bytes[at - 1], b' ' | b'\t' | b';' | b'(');
        let lax = !matches!(g.shape, Shape::Shell | Shape::Yaml);
        if g.line.iter().any(|mark| s.has(at, mark)) && (lax || spaced) {
            return s.take(s.end, Tint::Comment);
        }
        if let Some((open, _)) = g.block.filter(|(open, _)| s.has(at, open)) {
            self.push(Mode::Comment(1));
            return s.take(at + open.len(), Tint::Comment);
        }
        if let Some(Mode::Hole { open, close, deep }) = self.modes.last_mut() {
            *deep = deep.saturating_add((c == *open) as u16) - (c == *close) as u16;
            if *deep == 0 {
                self.modes.pop();
                s.operand = true;
                s.at += 1;
                return;
            }
        }
        let special = match g.shape {
            Shape::Json => s.json(),
            Shape::Toml => s.toml(),
            Shape::Yaml => return self.yaml(s, lang, g),
            Shape::Css => s.css(),
            Shape::Shell => s.shell(),
            _ => false,
        };
        if special {
            return;
        }
        if let Some(quote) = g.quotes.iter().find(|quote| s.has(at, quote.open)) {
            self.push(Mode::Text(quote));
            return s.take(at + quote.open.len(), Tint::String);
        }
        if s.starts_word(at, g) {
            return self.word(s, lang, g, defines);
        }
        if c.is_ascii_digit() || (c == b'.' && s.last != b'.' && !s.operand && s.digit(at + 1)) {
            s.operand = true;
            return s.take(s.number(g), Tint::Number);
        }
        if c == b'@' && s.starts_word(at + 1, g) && g.shape == Shape::Code {
            let to = s.after(at + 1, |b| b == b'.' || b == b'_' || b.is_ascii_alphanumeric());
            return s.take(to, Tint::Function);
        }
        if c == b'\'' && g.nests {
            return s.letter();
        }
        if c == b'/'
            && g.script
            && !s.operand
            && let Some(to) = s.regex()
        {
            s.operand = true;
            return s.take(to, Tint::String);
        }
        if c == b'<' && g.jsx && !s.operand && self.element(s) {
            return;
        }
        s.operand = matches!(c, b')' | b']' | b'}');
        s.value &= !matches!(c, b';' | b'{' | b'}');
        s.at += 1;
    }

    fn word(&mut self, s: &mut Scan, lang: Lang, g: &'static Grammar, defines: bool) {
        let (at, to) = (s.at, s.word_end(s.at, g));
        let (word, next) = (&s.text[at..to], &s.text[to..s.end]);
        if next.starts_with(['"', '\'', '#'])
            && g.prefixes.split(' ').any(|p| p.eq_ignore_ascii_case(word))
        {
            let hashes = next.bytes().take_while(|b| *b == b'#').count();
            if g.nests && word.contains('r') && next[hashes..].starts_with('"') {
                self.push(Mode::Raw(hashes));
                return s.take(to + hashes + 1, Tint::String);
            }
            if hashes == 0 {
                return s.take(to, Tint::String);
            }
        }
        let before = &s.text[..at];
        let member = before.ends_with('.') && !before.ends_with("..") && word != "await";
        let named = g.script && word != "default" && !s.operand && {
            next.starts_with(':') || next.starts_with("?:")
        };
        let calls = next.starts_with('(');
        let loose = g.script && calls && LOOSE.contains(&word);
        if lang.reserves(word) && !member && !named && !loose {
            s.operand = VALUES.contains(&word);
            s.defines = DEFINERS.contains(&word);
            return s.take(to, Tint::Keyword);
        }
        s.operand = true;
        let macros = g.nests && next.starts_with('!') && !next.starts_with("!=");
        let acts = matches!(g.shape, Shape::Code | Shape::Css | Shape::Shell);
        if acts && (defines || calls || macros) {
            return s.take(to, Tint::Function);
        }
        s.at = to;
    }

    fn element(&mut self, s: &mut Scan) -> bool {
        let name = s.at + 1;
        if s.has(name, ">") {
            self.push(Mode::Markup);
            s.at += 2;
            return true;
        }
        let to = s.name_end(name);
        let tail = &s.text[to..s.end];
        if to == name || tail.starts_with([',', '(', '=']) || tail.starts_with(" extends") {
            return false;
        }
        self.push(Mode::Tag { closing: false, inner: None });
        s.at = name;
        s.take(to, Tint::Keyword);
        true
    }

    fn markup(&mut self, s: &mut Scan) {
        let jsx = self.modes.last() == Some(&Mode::Markup);
        let special = |b: u8| b == b'<' || b == if jsx { b'{' } else { b'&' };
        s.at = s.after(s.at, |b| !special(b));
        if s.at >= s.end {
            return;
        }
        let at = s.at;
        match s.bytes[at] {
            b'{' => {
                self.push(Mode::Hole { open: b'{', close: b'}', deep: 1 });
                s.operand = false;
                s.at += 1;
            }
            b'&' => {
                let to = s.after(at + 1, |b| b == b'#' || b.is_ascii_alphanumeric());
                match s.has(to, ";") && to > at + 1 {
                    true => s.take(to + 1, Tint::Number),
                    false => s.at += 1,
                }
            }
            _ if !jsx && s.has(at, "<!--") => {
                self.push(Mode::Comment(1));
                s.take(at + 4, Tint::Comment);
            }
            _ => {
                let closing = s.has(at + 1, "/");
                let mark = closing || (!jsx && (s.has(at + 1, "!") || s.has(at + 1, "?")));
                let name = at + 1 + mark as usize;
                let to = s.name_end(name);
                if to == name && !(jsx && (closing || s.has(name, ">"))) {
                    s.at += 1;
                    return;
                }
                let inner = match &s.text[name..to].to_ascii_lowercase()[..] {
                    _ if jsx || closing => None,
                    "script" if s.text[to..].contains("\"ts\"") => Some(("ts", "</script")),
                    "script" => Some(("js", "</script")),
                    "style" => Some(("css", "</style")),
                    _ => None,
                };
                let inner = inner.and_then(|(name, tag)| Some((Lang::known(name)?, tag)));
                self.push(Mode::Tag { closing, inner });
                s.at = name;
                s.take(to, Tint::Keyword);
            }
        }
    }

    fn tag(&mut self, s: &mut Scan) {
        let jsx = self.lang().is_some_and(|lang| lang.grammar().script);
        let (at, c) = (s.at, s.bytes[s.at]);
        let to = s.name_end(at);
        if to > at {
            return s.take(to, Tint::Function);
        }
        match c {
            b'"' | b'\'' => {
                self.push(Mode::Text(&TAG_QUOTES[(c == b'\'') as usize]));
                s.take(at + 1, Tint::String);
            }
            b'/' if jsx && s.has(at, "//") => s.take(s.end, Tint::Comment),
            b'/' if jsx && s.has(at, "/*") => {
                self.push(Mode::Comment(1));
                s.take(at + 2, Tint::Comment);
            }
            b'{' if jsx => {
                self.push(Mode::Hole { open: b'{', close: b'}', deep: 1 });
                s.operand = false;
                s.at += 1;
            }
            b'>' => {
                let empty = at > 0 && s.bytes[at - 1] == b'/';
                match self.modes.pop() {
                    Some(Mode::Tag { closing: true, .. }) if jsx => {
                        self.modes.pop_if(|mode| *mode == Mode::Markup);
                    }
                    Some(Mode::Tag { closing: false, .. }) if jsx && !empty => {
                        self.push(Mode::Markup);
                    }
                    Some(Mode::Tag { inner: Some((lang, tag)), .. }) if !empty => {
                        self.push(Mode::Embed(Some(lang), Until::Tag(tag)));
                    }
                    _ => {}
                }
                s.operand = true;
                s.at += 1;
            }
            _ => s.at = s.after(at + 1, |b| b >= 0x80),
        }
    }

    fn yaml(&mut self, s: &mut Scan, lang: Lang, g: &'static Grammar) {
        let at = s.at;
        let fresh = matches!(s.last, 0 | b'-' | b':' | b'[' | b'{' | b',' | b'?');
        if let Some(quote) = g.quotes.iter().find(|quote| fresh && s.has(at, quote.open)) {
            if let Some(to) = s.quoted_key(at, b':') {
                return s.take(to, Tint::Function);
            }
            self.push(Mode::Text(quote));
            return s.take(at + quote.open.len(), Tint::String);
        }
        let c = s.bytes[at];
        let mark = s.bytes[at + 1..s.end].first().is_none_or(|b| b.is_ascii_whitespace());
        if matches!(c, b'[' | b']' | b'{' | b'}' | b',')
            || (matches!(c, b':' | b'-' | b'?') && mark)
        {
            s.at += 1;
            return;
        }
        if at == 0 && (s.has(0, "---") || s.has(0, "...")) {
            return s.take(3, Tint::Keyword);
        }
        if matches!(c, b'|' | b'>') && fresh {
            let line = s.text.trim_start();
            let own = line.trim_start_matches(['-', ' ']);
            let key = s.text.len() - if own.starts_with(['|', '>']) { line } else { own }.len();
            s.next = Some(Mode::Indented(key));
            return s.take(at + 1, Tint::Keyword);
        }
        let mut to = at;
        while to < s.end {
            let gap = s.bytes.get(to + 1).is_none_or(|b| b.is_ascii_whitespace());
            match s.bytes[to] {
                b':' if gap && fresh => return s.take(to, Tint::Function),
                b',' | b'[' | b']' | b'{' | b'}' => break,
                b' ' | b'\t' if s.has(to + 1, "#") => break,
                _ => to += 1,
            }
        }
        let to = to.max(at + 1).min(s.end);
        let to = s.text.ceil_char_boundary(to);
        let value = s.text[at..to].trim_end();
        let sign = value.trim_start_matches(['-', '+']);
        let number = sign.starts_with(|c: char| c.is_ascii_digit()) && sign.parse::<f64>().is_ok();
        match () {
            _ if fresh && lang.reserves(value) => s.take(at + value.len(), Tint::Keyword),
            _ if fresh && number => s.take(at + value.len(), Tint::Number),
            _ => s.at = to,
        }
    }

    fn markdown(&mut self, s: &mut Scan) {
        let (at, c) = (s.at, s.bytes[s.at]);
        let start = s.after(at, |b| b == b' ' || b == b'\t');
        if at == 0 && start < s.end {
            let mark = s.bytes[start];
            let run = s.after(start, |b| b == mark) - start;
            let rest = &s.text[s.text.ceil_char_boundary(start + run)..s.end];
            let spaced = rest.starts_with(' ');
            match mark {
                b'`' | b'~' if run >= 3 && !rest.contains('`') => {
                    let lang = Lang::labelled(rest, "");
                    self.push(Mode::Embed(lang, Until::Fence(mark, run)));
                    return s.take(s.end, Tint::Comment);
                }
                b'#' if run <= 6 && (spaced || rest.is_empty()) => {
                    return s.take(s.end, Tint::Keyword);
                }
                b'>' => return s.take(start + run, Tint::Comment),
                b'-' | b'*' | b'+' if run == 1 && spaced => {
                    return s.take(start + 1, Tint::Keyword);
                }
                b'0'..=b'9' => {
                    let dot = s.after(start, |b| b.is_ascii_digit());
                    if s.has(dot, ". ") {
                        return s.take(dot + 1, Tint::Keyword);
                    }
                }
                _ => {}
            }
        }
        match c {
            b'\\' => s.at = s.text.ceil_char_boundary((at + 2).min(s.end)),
            b'`' => {
                let run = s.after(at, |b| b == b'`') - at;
                let close = s.text[at + run..s.end].find(&s.text[at..at + run]);
                match close {
                    Some(n) => s.take(at + run + n + run, Tint::String),
                    None => s.at += run,
                }
            }
            b'<' if s.has(at, "<!--") => {
                self.push(Mode::Comment(1));
                s.take(at + 4, Tint::Comment);
            }
            b']' if s.has(at, "](") => {
                s.at += 2;
                if let Some(n) = s.text[s.at..s.end].find(')') {
                    s.take(s.at + n, Tint::Function);
                }
            }
            _ => s.at = s.after(at + 1, |b| !matches!(b, b'\\' | b'`' | b'<' | b']')),
        }
    }
}

impl Scan<'_> {
    fn take(&mut self, to: usize, tint: Tint) {
        let (from, to) = (self.at as u32, to.min(self.end));
        if from < to as u32 {
            match self.out.last_mut() {
                Some((range, last)) if range.end == from && *last == tint => range.end = to as u32,
                _ => self.out.push((from..to as u32, tint)),
            }
        }
        self.at = to;
    }

    fn has(&self, at: usize, mark: &str) -> bool {
        self.bytes[at.min(self.end)..self.end].starts_with(mark.as_bytes())
    }

    fn find(&self, tag: &str) -> Option<usize> {
        let rest = self.bytes[self.at..].windows(tag.len());
        rest.into_iter().position(|w| w.eq_ignore_ascii_case(tag.as_bytes())).map(|n| self.at + n)
    }

    fn after(&self, at: usize, belongs: impl Fn(u8) -> bool) -> usize {
        let at = at.min(self.end);
        at + self.bytes[at..self.end].iter().take_while(|b| belongs(**b)).count()
    }

    fn digit(&self, at: usize) -> bool {
        at < self.end && self.bytes[at].is_ascii_digit()
    }

    fn starts_word(&self, at: usize, g: &Grammar) -> bool {
        let Some(c) = self.bytes[..self.end].get(at) else { return false };
        let dash = *c == b'-' && g.shape == Shape::Css;
        c.is_ascii_alphabetic()
            || *c >= 0x80
            || *c == b'_'
            || (*c == b'$' && g.script)
            || (dash
                && self.bytes.get(at + 1).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'-'))
    }

    fn word_end(&self, at: usize, g: &Grammar) -> usize {
        self.after(at, |b| {
            b.is_ascii_alphanumeric()
                || b >= 0x80
                || b == b'_'
                || (b == b'-' && g.dash)
                || (b == b'$' && g.script)
        })
    }

    fn name_end(&self, at: usize) -> usize {
        if !self.bytes[..self.end].get(at).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'@') {
            return at;
        }
        self.after(at + 1, |b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    }

    fn number(&self, g: &Grammar) -> usize {
        let hex = self.has(self.at, "0x");
        let mut at = self.at + 1;
        while at < self.end {
            let (b, before) = (self.bytes[at], self.bytes[at - 1]);
            let sign = matches!(b, b'+' | b'-') && !hex && matches!(before, b'e' | b'E');
            let belongs = b.is_ascii_alphanumeric()
                || b == b'_'
                || (b == b'.' && self.digit(at + 1))
                || (sign && self.digit(at + 1))
                || (b == b'%' && g.shape == Shape::Css)
                || (matches!(b, b'-' | b':' | b'+') && g.shape == Shape::Toml);
            if !belongs {
                break;
            }
            at += 1;
        }
        at
    }

    fn letter(&mut self) {
        let at = self.at;
        let char = self.text[at + 1..self.end].chars().next();
        let close = match char {
            Some('\\') => self.text[at + 1..self.end]
                .char_indices()
                .skip(2)
                .find(|(_, c)| *c == '\'')
                .map(|(n, _)| at + 1 + n),
            Some(c) => Some(at + 1 + c.len_utf8()).filter(|close| self.has(*close, "'")),
            None => None,
        };
        match close {
            Some(close) => self.take(close + 1, Tint::String),
            None => self.at += 1,
        }
        self.operand = true;
    }

    fn regex(&self) -> Option<usize> {
        let (mut at, mut class) = (self.at + 1, false);
        while at < self.end {
            match self.bytes[at] {
                b'\\' => at += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => return Some(self.after(at + 1, |b| b.is_ascii_alphabetic())),
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn quoted_key(&self, at: usize, mark: u8) -> Option<usize> {
        let quote = *self.bytes.get(at).filter(|b| matches!(b, b'"' | b'\''))?;
        let mut to = at + 1;
        while to < self.end && self.bytes[to] != quote {
            to += 1 + (self.bytes[to] == b'\\' && quote == b'"') as usize;
        }
        let next = self.after(to + 1, |b| b == b' ' || b == b'\t');
        (next < self.end && self.bytes[next] == mark).then_some(to + 1)
    }

    fn json(&mut self) -> bool {
        let bare = self.after(self.at, |b| b == b'_' || b == b'$' || b.is_ascii_alphanumeric());
        let bare = (bare > self.at && self.has(bare, ":")).then_some(bare);
        let key = self.quoted_key(self.at, b':').or(bare);
        if let Some(to) = key {
            self.take(to, Tint::Function);
        }
        key.is_some()
    }

    fn toml(&mut self) -> bool {
        if self.last == 0 && self.bytes[self.at] == b'[' {
            let to = self.text[..self.end].rfind(']').map_or(0, |at| at + 1).max(self.at);
            let inside = &self.text[self.at..to];
            let tail = self.text[to..self.end].trim_start();
            if to > self.at && !inside.contains(',') && (tail.is_empty() || tail.starts_with('#')) {
                self.take(to, Tint::Keyword);
                return true;
            }
        }
        if !matches!(self.last, 0 | b'{' | b',' | b'.') {
            return false;
        }
        let name = |b: u8| matches!(b, b'_' | b'-' | b'.') || b.is_ascii_alphanumeric();
        let mut at = self.at;
        loop {
            let to = self.after(at, name);
            let quoted = self.quoted_key(to, b'=').or_else(|| self.quoted_key(to, b'.'));
            match quoted {
                Some(next) => at = next,
                None if to == at => break,
                None => at = to,
            }
        }
        let next = self.after(at, |b| b == b' ' || b == b'\t');
        let key = at > self.at && self.has(next, "=");
        if key {
            self.take(at, Tint::Function);
        }
        key
    }

    fn css(&mut self) -> bool {
        let (at, c) = (self.at, self.bytes[self.at]);
        let to = self.after(at + 1, |b| b == b'-' || b == b'_' || b.is_ascii_alphanumeric());
        let word = &self.bytes[at + 1..to];
        match c {
            b'@' | b'!' if to > at + 1 => self.take(to, Tint::Keyword),
            b'#' if self.value && word.iter().all(u8::is_ascii_hexdigit) => {
                self.take(to, Tint::Number);
            }
            b'#' | b'.' if !self.value && !word.is_empty() && !self.digit(at + 1) => self.at = to,
            b'-' | b'a'..=b'z' | b'$' | b'@' if matches!(self.last, 0 | b'{' | b'}' | b';') => {
                let colon = self.after(to, |b| b == b' ');
                let value = &self.text[colon..self.end];
                let ends = value.find([';', '{', '}']).map(|n| value.as_bytes()[n]);
                if !value.starts_with(':') || ends == Some(b'{') || word.is_empty() {
                    return false;
                }
                self.take(to, Tint::Function);
                self.value = true;
            }
            _ => return false,
        }
        true
    }

    fn variable(&self, at: usize) -> usize {
        match self.bytes[..self.end].get(at + 1) {
            Some(b'{') => {
                let to = self.after(at, |b| b != b'}');
                (to + 1).min(self.end)
            }
            Some(b) if b.is_ascii_alphabetic() || *b == b'_' => {
                self.after(at + 1, |b| b == b'_' || b.is_ascii_alphanumeric())
            }
            Some(b'0'..=b'9' | b'@' | b'*' | b'#' | b'?' | b'!' | b'$') => at + 2,
            _ => at,
        }
    }

    fn shell(&mut self) -> bool {
        let at = self.at;
        match self.bytes[at] {
            b'\\' => self.at = self.text.ceil_char_boundary((at + 2).min(self.end)),
            b'$' if self.variable(at) > at + 1 => self.take(self.variable(at), Tint::Function),
            b'<' if self.has(at, "<<<") => self.at += 3,
            b'<' if self.has(at, "<<") && !self.text[..at].contains("((") => {
                let word = self.after(at + 2, |b| matches!(b, b'-' | b' ' | b'"' | b'\'' | b'\\'));
                let to = self.after(word, |b| b == b'_' || b.is_ascii_alphanumeric());
                if to == word || self.digit(word) {
                    self.at += 2;
                    return true;
                }
                self.next = Some(Mode::Heredoc(self.text[word..to].into()));
                self.at += 2;
                self.take(
                    to + self.has(to, "'") as usize + self.has(to, "\"") as usize,
                    Tint::String,
                );
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Tint::*, *};

    type Text = std::string::String;

    fn lang(name: &str) -> Lang {
        Lang::known(name).unwrap()
    }

    fn tinted(name: &str, text: &str) -> Vec<(Tint, Text)> {
        let mut state = State::new(lang(name));
        let mut all = vec![];
        for line in text.lines() {
            let mut spans = vec![];
            state.paint(line, &mut spans);
            let part = |(at, tint): (Range<u32>, Tint)| {
                (tint, line[at.start as usize..at.end as usize].to_owned())
            };
            all.extend(spans.into_iter().map(part));
        }
        all
    }

    fn only(tint: Tint, name: &str, text: &str) -> Vec<Text> {
        let all = tinted(name, text).into_iter();
        all.filter(|(found, _)| *found == tint).map(|(_, text)| text).collect()
    }

    #[test]
    fn each_language_comments_with_its_own_mark() {
        let remark = |name: &str, before: &str| {
            let mut state = State::new(lang(name));
            before.lines().for_each(|line| state.paint(line, &mut vec![]));
            state.remark()
        };
        for (names, mark) in [
            ("rust js ts tsx c cpp go java scss json", "//"),
            ("python toml yaml shell", "#"),
            ("sql", "--"),
        ] {
            for name in names.split(' ') {
                assert_eq!(remark(name, ""), Some(Remark::Line(mark)), "{name}");
            }
        }
        assert_eq!(remark("css", ""), Some(Remark::Block("/*", "*/")));
        assert_eq!(remark("css", "/* a"), None, "ya está dentro de uno");
        for name in ["html", "markdown"] {
            assert_eq!(remark(name, ""), Some(Remark::Block("<!--", "-->")), "{name}");
        }
        assert_eq!(remark("html", "<script>"), Some(Remark::Line("//")));
        assert_eq!(remark("html", "<style>"), Some(Remark::Block("/*", "*/")));
        assert_eq!(remark("html", "<p"), None, "no cabe dentro de una etiqueta");
        assert_eq!(remark("markdown", "```py"), Some(Remark::Line("#")));
        assert_eq!(remark("markdown", "```nada"), None);
        assert_eq!(remark("tsx", "a = <p>"), Some(Remark::Block("{/*", "*/}")));
    }

    #[test]
    fn a_language_is_known_by_its_file_its_first_line_or_its_label() {
        let of = |path: &str, first: &str| Lang::of(Path::new(path), first);
        for (path, name) in [
            ("src/main.rs", "rust"),
            ("A.PY", "python"),
            ("x.mjs", "javascript"),
            ("x.ts", "typescript"),
            ("x.tsx", "tsx"),
            ("package.json", "json"),
            ("Cargo.lock", "toml"),
            ("a/.github/ci.yml", "yaml"),
            ("index.html", "html"),
            ("x.css", "css"),
            ("README.md", "markdown"),
            (".zshrc", "shell"),
        ] {
            assert_eq!(of(path, ""), Some(lang(name)), "{path}");
        }
        assert_eq!(of("run", "#!/usr/bin/env -S python3.12 -u"), Some(lang("python")));
        assert_eq!(of("run", "#!/bin/sh"), Some(lang("shell")));
        assert_eq!(of("page", "<!DOCTYPE html>"), Some(lang("html")));
        assert_eq!(of("x.css", "#!/bin/sh"), Some(lang("css")));
        for (path, first) in
            [("LICENSE", "MIT"), ("a.bin", ""), ("", ""), ("rs", ""), ("ñ", "ññññññññ")]
        {
            assert_eq!(of(path, first), None, "{path}");
        }
        let label = |label| Lang::labelled(label, "");
        assert_eq!(label("TS title=\"a\""), Some(lang("typescript")));
        assert_eq!(label("rust,ignore"), Some(lang("rust")));
        assert_eq!(label("src/app.py"), Some(lang("python")));
        assert_eq!((label(""), label("text")), (None, None));
        assert_eq!(Lang::labelled("", "#!/bin/bash"), Some(lang("shell")));
    }

    #[test]
    fn rust_is_read() {
        let text = "/* a /* b */ c\n\
                    */ fn uno<'a>(x: &'a str) -> char { print!(\"{}\\\"\", 1..2); 'x' }\n\
                    let r = r#\"a \" b\nfn\"#; b\"x\"; 0x1f_u8 + 1.5e-3; a.await // fin";
        assert_eq!(only(Comment, "rust", text), ["/* a /* b */ c", "*/", "// fin"]);
        assert_eq!(only(Function, "rust", text), ["uno", "print"]);
        assert_eq!(only(Number, "rust", text), ["1", "2", "0x1f_u8", "1.5e-3"]);
        let strings = ["\"{}\\\"\"", "'x'", "r#\"a \" b", "fn\"#", "b\"x\""];
        assert_eq!(only(String, "rust", text), strings);
        assert_eq!(only(Keyword, "rust", text), ["fn", "str", "char", "let", "await"]);
    }

    #[test]
    fn python_is_read() {
        let text = "@app.get('/')\n\
                    async def f(x=None):\n\
                    \x20   \"\"\"doc\n    if\n    \"\"\"\n    return rf'{x}\\'' # no";
        assert_eq!(only(Function, "python", text), ["@app.get", "f"]);
        assert_eq!(only(Keyword, "python", text), ["async", "def", "None", "return"]);
        let strings = ["'/'", "\"\"\"doc", "    if", "    \"\"\"", "rf'{x}\\''"];
        assert_eq!(only(String, "python", text), strings);
        assert_eq!(only(Comment, "python", text), ["# no"]);
    }

    #[test]
    fn scripts_nest_templates_regexes_and_elements() {
        let text =
            "const a = `x ${b ? `y ${1}` : { c: 2 }} z\nw` / 2 / 3; m.default(/[/'\"]+/g, x)";
        assert_eq!(only(String, "ts", text), ["`x ${", "`y ${", "`", " z", "w`", "/[/'\"]+/g"]);
        assert_eq!(only(Number, "ts", text), ["1", "2", "2", "3"]);
        assert_eq!(only(Function, "ts", text), ["default"]);
        let text = "return <A.B // it's\n x=\"1\" on={() => f(<b/>)}>\n\
                    don't if {n < 3 && <></>} for\n\
                    </A.B> / 2";
        assert_eq!(only(Keyword, "tsx", text), ["return", "A.B", "b", "A.B"]);
        assert_eq!(only(String, "tsx", text), ["\"1\""]);
        assert_eq!(only(Function, "tsx", text), ["x", "on", "f"]);
        assert_eq!(only(Number, "tsx", text), ["3", "2"]);
        let text = "const f = async <T,>(x: A<T>): Promise<string> => 'a'";
        assert_eq!(only(String, "tsx", text), ["'a'"]);
        assert_eq!(only(Keyword, "tsx", text), ["const", "async", "string"]);
    }

    #[test]
    fn data_files_tell_keys_from_values() {
        let text = "{ \"a\\\"b\": \"c\", \"n\": -1.5, \"t\": [true, null] }";
        assert_eq!(only(Function, "json", text), ["\"a\\\"b\"", "\"n\"", "\"t\""]);
        assert_eq!(only(String, "json", text), ["\"c\""]);
        assert_eq!(only(Keyword, "json", text), ["true", "null"]);
        let text = "[a.\"b c\"] # x\nk-1.z = { v = \"1\", w = 'c:\\' }\nl = [\n  [1, 2],\n]\n\
                    m = '''\nn = 1'''\nd = 2026-12-25T10:00:00Z";
        assert_eq!(only(Function, "toml", text), ["k-1.z", "v", "w", "l", "m", "d"]);
        assert_eq!(only(Keyword, "toml", text), ["[a.\"b c\"]"]);
        assert_eq!(only(String, "toml", text), ["\"1\"", "'c:\\'", "'''", "n = 1'''"]);
        assert_eq!(only(Number, "toml", text), ["1", "2", "2026-12-25T10:00:00Z"]);
        let text = "# c\na-b: it's # d\nc: {d: 1, e: true}\nf: 'it''s'\n- run: |\n    if: x\n\
                    \n    # y\n  n: \"z\\\"\"\nu: http://a#b\non: yes";
        assert_eq!(
            only(Function, "yaml", text),
            ["a-b", "c", "d", "e", "f", "run", "n", "u", "on"]
        );
        assert_eq!(only(String, "yaml", text), ["'it''s'", "    if: x", "    # y", "\"z\\\"\""]);
        assert_eq!(only(Comment, "yaml", text), ["# c", "# d"]);
        assert_eq!(only(Keyword, "yaml", text), ["true", "|", "yes"]);
    }

    #[test]
    fn pages_carry_styles_and_scripts() {
        let text = "<!-- a\n\
                    b --><p class='x'>' &amp; <4</p>\
                    <STYLE>a:hover { color:#fff; top:2px }</STYLE>\n\
                    <script>\nlet s = \"</script><b>";
        assert_eq!(only(Comment, "html", text), ["<!-- a", "b -->"]);
        let words = ["p", "p", "STYLE", "STYLE", "script", "let", "script", "b"];
        assert_eq!(only(Keyword, "html", text), words);
        assert_eq!(only(Function, "html", text), ["class", "color", "top"]);
        assert_eq!(only(Number, "html", text), ["&amp;", "#fff", "2px"]);
        let text = "@media print {\n  #fab.b, a:hover { --x: var(--y) !important; }\n}/* f */";
        assert_eq!(only(Keyword, "css", text), ["@media", "!important"]);
        assert_eq!(only(Function, "css", text), ["--x", "var"]);
        assert_eq!(only(Number, "css", text), Vec::<&str>::new());
    }

    #[test]
    fn markdown_reads_its_blocks_in_their_language() {
        let text = "# Uno\n- a `b` [c](d.md)\n```rust\nlet a = \"\n```\nlet\n~~~\nlet\n~~~\n1. x";
        assert_eq!(only(Keyword, "md", text), ["# Uno", "-", "let", "1."]);
        assert_eq!(only(String, "md", text), ["`b`", "\""]);
        assert_eq!(only(Function, "md", text), ["d.md"]);
        assert_eq!(only(Comment, "md", text), ["```rust", "```", "~~~", "~~~"]);
    }

    #[test]
    fn shell_reads_variables_and_here_documents() {
        let text = "for f in \"$(ls \"$D\")\" ${x#y}; do # z\ncat <<'EOF' | wc\nif \"\nEOF\n\
                    echo it\\'s $1 a#b\ndone";
        assert_eq!(only(Keyword, "sh", text), ["for", "in", "do", "done"]);
        assert_eq!(only(Function, "sh", text), ["$D", "${x#y}", "$1"]);
        assert_eq!(only(Comment, "sh", text), ["# z"]);
        let strings = ["\"$(", "\"", "\"", "\"", "'EOF'", "if \"", "EOF"];
        assert_eq!(only(String, "sh", text), strings);
    }

    #[test]
    fn a_string_left_open_ends_with_its_line() {
        let state = |text: &str| {
            let mut state = State::new(lang("js"));
            state.paint(text, &mut vec![]);
            state.modes.len()
        };
        assert_eq!([state("a = 'b"), state("a = 'b\\"), state("a = 'b\\\\")], [0, 1, 0]);
    }

    #[test]
    fn huge_lines_have_no_color_and_change_nothing() {
        let mut state = State::new(lang("js"));
        state.paint("/* abierto", &mut vec![]);
        let (before, mut spans) = (state.clone(), vec![]);
        state.paint(&"x = 1; ".repeat(LONG), &mut spans);
        assert_eq!((&state, &spans), (&before, &vec![]));
        state.paint(&"x = 1; */".repeat(LONG), &mut spans);
        assert_eq!((state, spans), (State::new(lang("js")), vec![]));
    }

    #[test]
    fn broken_text_never_panics_nor_stops() {
        let pieces = [
            "\"",
            "'",
            "`",
            "${",
            "{",
            "}",
            "$(",
            ")",
            "/*",
            "*/",
            "<!--",
            "-->",
            "<a",
            "</a>",
            "/>",
            ">",
            "<",
            "</",
            "<script>",
            "</script>",
            "```",
            "```js",
            "\\",
            "é",
            "日",
            "#",
            "r#\"",
            "\"#",
            "<<EOF",
            "EOF",
            ": ",
            "- ",
            "|",
            "[",
            "]",
            "=",
            " ",
            "if",
            "x",
            "1",
            ".",
            "@",
            "!",
            "&",
            "/",
            "(",
            "$",
            ",",
            "\u{1}",
            "](",
            "'''",
            "--",
            ";",
        ];
        let mut seed = 7u64;
        for ix in 0..GRAMMARS.len() {
            let mut state = State::new(Lang(ix));
            for _ in 0..4000 {
                let mut line = Text::new();
                for _ in 0..seed % 13 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    line.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
                }
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let mut spans = vec![];
                state.paint(&line, &mut spans);
                let mut last = 0;
                for (at, _) in spans {
                    assert!(last <= at.start && at.start < at.end, "{line}");
                    assert!(line.get(at.start as usize..at.end as usize).is_some(), "{line}");
                    last = at.end;
                }
                assert!(state.modes.len() <= DEEP);
            }
        }
    }
}
