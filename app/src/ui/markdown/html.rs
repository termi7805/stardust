use std::ops::Range;

const KNOWN: [&str; 36] = [
    "a", "b", "br", "center", "code", "del", "details", "div", "em", "h1", "h2", "h3", "h4", "h5",
    "h6", "hr", "i", "img", "ins", "kbd", "p", "picture", "s", "samp", "small", "source", "span",
    "strike", "strong", "sub", "summary", "sup", "tt", "u", "var", "wbr",
];
const RAW: [&str; 9] =
    ["iframe", "noembed", "noframes", "plaintext", "script", "style", "textarea", "title", "xmp"];
const MAX_ATTRIBUTES: usize = 40;
const ENTITIES: [(&str, char); 7] = [
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{A0}'),
    ("copy", '©'),
];

#[derive(Debug, PartialEq)]
pub struct Tag {
    pub name: &'static str,
    pub closes: bool,
    attributes: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
pub enum Part {
    Text,
    Note,
    Tag(Tag),
    Other,
    Raw,
}

impl Tag {
    pub fn read(text: &str) -> Option<Self> {
        let (tag, len) = scan(text)?;
        let known = KNOWN.iter().find(|known| tag.name.eq_ignore_ascii_case(known))?;
        (len == text.len()).then(|| tag.known(known))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let own = self.attributes.iter().find(|(own, _)| own == name);
        own.map(|(_, value)| value.as_str())
    }
}

pub fn svg_root(text: &str) -> Option<Tag> {
    let mut rest = text;
    loop {
        rest = &rest[rest.find('<')?..];
        let skipped = [("<!--", "-->"), ("<?", "?>"), ("<!", ">")];
        let Some((_, close)) = skipped.iter().find(|(open, _)| rest.starts_with(open)) else {
            break;
        };
        rest = &rest[rest.find(close)? + close.len()..];
    }
    let (tag, _) = scan(rest)?;
    (tag.name.rsplit(':').next() == Some("svg")).then(|| tag.known("svg"))
}

pub fn parts(html: &str) -> impl Iterator<Item = (Range<usize>, Part)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at;
        let rest = html.get(at..).filter(|rest| !rest.is_empty())?;
        let (len, part) = next(rest);
        at += len;
        Some((start..at, part))
    })
}

fn next(rest: &str) -> (usize, Part) {
    if rest.starts_with("<!--") {
        return match rest.find("-->") {
            Some(end) => (end + 3, Part::Note),
            None => (rest.len(), Part::Raw),
        };
    }
    let opens = |at: usize| {
        let byte = rest.as_bytes().get(at + 1);
        byte.is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
    };
    if !rest.starts_with('<') || !opens(0) {
        let found = rest.match_indices('<').map(|(at, _)| at).find(|at| *at > 0 && opens(*at));
        return (found.unwrap_or(rest.len()), Part::Text);
    }
    let Some((tag, len)) = scan(rest) else { return (rest.len(), Part::Other) };
    if let Some(raw) = RAW.iter().find(|raw| tag.name.eq_ignore_ascii_case(raw)) {
        return (if tag.closes { len } else { raw_end(rest, len, raw) }, Part::Raw);
    }
    match KNOWN.iter().find(|known| tag.name.eq_ignore_ascii_case(known)) {
        Some(known) => (len, Part::Tag(tag.known(known))),
        None => (len, Part::Other),
    }
}

fn raw_end(rest: &str, from: usize, name: &str) -> usize {
    let closes = |at: &usize| {
        let tail = &rest.as_bytes()[at + 2..];
        tail.get(..name.len()).is_some_and(|own| own.eq_ignore_ascii_case(name.as_bytes()))
    };
    let found = rest[from..].match_indices("</").map(|(at, _)| from + at).find(closes);
    let end = found.and_then(|at| Some(at + rest[at..].find('>')? + 1));
    end.unwrap_or(rest.len())
}

struct Scanned<'a> {
    name: &'a str,
    closes: bool,
    attributes: Vec<(&'a str, &'a str)>,
}

impl Scanned<'_> {
    fn known(self, name: &'static str) -> Tag {
        let own = |(name, value): (&str, &str)| (name.to_ascii_lowercase(), decoded(value));
        let attributes = self.attributes.into_iter().map(own).collect();
        Tag { name, closes: self.closes, attributes }
    }
}

fn scan(text: &str) -> Option<(Scanned<'_>, usize)> {
    let bytes = text.as_bytes();
    let run = |from: usize, end: &dyn Fn(u8) -> bool| {
        bytes[from..].iter().position(|b| end(*b)).map(|len| from + len)
    };
    let closes = bytes.get(1) == Some(&b'/');
    let start = 1 + usize::from(closes);
    let ends = |b: u8| b.is_ascii_whitespace() || matches!(b, b'/' | b'>');
    let mut at = run(start, &ends)?;
    let mut tag = Scanned { name: &text[start..at], closes, attributes: vec![] };
    loop {
        at = run(at, &|b| !b.is_ascii_whitespace() && b != b'/')?;
        if bytes[at] == b'>' {
            return Some((tag, at + 1));
        }
        let from = at;
        at = run(at + 1, &|b| ends(b) || b == b'=')?;
        let name = &text[from..at];
        let next = run(at, &|b| !b.is_ascii_whitespace())?;
        let mut value = "";
        if bytes[next] == b'=' {
            at = run(next + 1, &|b| !b.is_ascii_whitespace())?;
            let quote = bytes[at];
            if matches!(quote, b'"' | b'\'') {
                let end = run(at + 1, &|b| b == quote)?;
                (value, at) = (&text[at + 1..end], end + 1);
            } else {
                let end = run(at, &|b| b.is_ascii_whitespace() || b == b'>')?;
                (value, at) = (&text[at..end], end);
            }
        }
        if tag.attributes.len() < MAX_ATTRIBUTES {
            tag.attributes.push((name, value));
        }
    }
}

pub fn decoded(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(10).position(|b| b == b';');
        let found = end.and_then(|end| Some((entity(&rest[1..end])?, end + 1)));
        let (c, len) = found.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[len..];
    }
    out + rest
}

fn entity(name: &str) -> Option<char> {
    let Some(number) = name.strip_prefix('#') else {
        return ENTITIES.iter().find(|(own, _)| *own == name).map(|(_, c)| *c);
    };
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => number.parse(),
    };
    char::from_u32(code.ok()?).filter(|c| *c != '\0')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(html: &str) -> Vec<(&str, Part)> {
        parts(html).map(|(range, part)| (&html[range], part)).collect()
    }

    fn src(html: &str) -> Option<String> {
        Tag::read(html)?.get("src").map(str::to_owned)
    }

    #[test]
    fn an_attribute_is_read_however_it_is_written() {
        for html in [
            r#"<img src="a.png">"#,
            "<img src='a.png'>",
            "<img src=a.png>",
            "<IMG SRC=a.png />",
            "<img\n  alt='>'\n  src = \"a.png\"\n/>",
            "<img hidden src=\"a.png\" src=\"b.png\">",
            "<img src=\"&#97;&#x2e;png\">",
        ] {
            assert_eq!(src(html).as_deref(), Some("a.png"), "{html}");
        }
        assert_eq!(src("<img src=a/b.png>").as_deref(), Some("a/b.png"));
        for bad in ["<img", "<img src=\"a.png>", "<imgsrc=a>", "<img src=a> b", "<>", "<"] {
            assert_eq!(Tag::read(bad), None, "{bad}");
        }
        let many = format!("<img {}src=a>", "x ".repeat(MAX_ATTRIBUTES));
        assert_eq!(src(&many), None);
    }

    #[test]
    fn known_tags_are_told_from_the_rest() {
        let read = read("a < b <P>c</p><!-- <img> --><table><script>\"<img>\"</SCRIPT >d");
        let shown: Vec<_> = read
            .iter()
            .map(|(text, part)| match part {
                Part::Tag(tag) => (*text, tag.name),
                Part::Text => (*text, "text"),
                Part::Note => (*text, "note"),
                Part::Other => (*text, "other"),
                Part::Raw => (*text, "raw"),
            })
            .collect();
        let expected = [
            ("a < b ", "text"),
            ("<P>", "p"),
            ("c", "text"),
            ("</p>", "p"),
            ("<!-- <img> -->", "note"),
            ("<table>", "other"),
            ("<script>\"<img>\"</SCRIPT >", "raw"),
            ("d", "text"),
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn what_never_ends_is_left_whole() {
        for html in ["<img src=\"a <img>", "<!-- <img>", "<script><img>", "<ñ", "<a b=", "</"] {
            let read = read(html);
            assert_eq!(read.len(), 1, "{html}");
            assert!(!matches!(read[0].1, Part::Tag(_)), "{html}");
        }
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(decoded("a &amp; b &lt;&#241;&#xF1;&gt; &nada; &amp"), "a & b <ññ> &nada; &amp");
        assert_eq!(decoded("&#0;&#xD800;&&;&ñ;"), "&#0;&#xD800;&&;&ñ;");
    }
}
