#[derive(Debug)]
pub struct Node {
    pub key: Option<String>,
    from: usize,
    pub start: usize,
    pub end: usize,
    pub children: Vec<Node>,
}

impl Node {
    pub fn member(&self, key: &str) -> Option<&Self> {
        self.children.iter().rfind(|child| child.key.as_deref() == Some(key))
    }
}

pub fn parse(json: &str) -> Node {
    let mut reader = Reader { bytes: json.as_bytes(), at: 0 };
    reader.skip();
    reader.value()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn now(&self) -> u8 {
        self.bytes.get(self.at).copied().unwrap_or(b'}')
    }

    fn skip(&mut self) {
        while self.bytes.get(self.at).is_some_and(|b| b.is_ascii_whitespace() || *b == b',') {
            self.at += 1;
        }
    }

    fn string(&mut self) -> String {
        let start = self.at;
        self.at += 1;
        while self.at < self.bytes.len() && self.bytes[self.at] != b'"' {
            self.at += if self.bytes[self.at] == b'\\' { 2 } else { 1 };
        }
        self.at = (self.at + 1).min(self.bytes.len());
        serde_json::from_slice(&self.bytes[start..self.at]).unwrap_or_default()
    }

    fn value(&mut self) -> Node {
        let start = self.at;
        let mut children = vec![];
        match self.now() {
            b'"' => _ = self.string(),
            open @ (b'{' | b'[') => {
                self.at += 1;
                self.skip();
                while !matches!(self.now(), b'}' | b']') {
                    let from = self.at;
                    let key = (open == b'{').then(|| {
                        let key = self.string();
                        while self.now().is_ascii_whitespace() || self.now() == b':' {
                            self.at += 1;
                        }
                        key
                    });
                    children.push(Node { key, from, ..self.value() });
                    self.skip();
                }
                self.at = (self.at + 1).min(self.bytes.len());
            }
            _ => {
                while !matches!(self.now(), b',' | b'}' | b']') && !self.now().is_ascii_whitespace()
                {
                    self.at += 1;
                }
            }
        }
        Node { key: None, from: start, start, end: self.at, children }
    }
}

fn margin(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |end| end + 1)..at];
    &line[..line.len() - line.trim_start().len()]
}

fn step(text: &str) -> &str {
    let root = parse(text);
    let first = root.children.first().filter(|first| text[..first.from].contains('\n'));
    first.map(|first| margin(text, first.from)).filter(|m| !m.is_empty()).unwrap_or("  ")
}

pub fn append(text: &str, into: &Node, lines: &[String]) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let step = step(text);
    let write = |margin: &str| {
        let line = |line: &String| {
            let bare = line.trim_start();
            let depth = (line.len() - bare.len()) / 2;
            format!("{margin}{}{bare}", step.repeat(depth))
        };
        lines.iter().map(line).collect::<Vec<_>>().join(newline)
    };
    let Some(last) = into.children.last() else {
        let outer = margin(text, into.start);
        let inner = write(&format!("{outer}{step}"));
        let (open, close) = (&text[..=into.start], &text[into.end - 1..]);
        return format!("{open}{newline}{inner}{newline}{outer}{close}");
    };
    let (before, after) = text.split_at(last.end);
    let first = into.children[0].from;
    if text[into.start..first].contains('\n') {
        return format!("{before},{newline}{}{after}", write(margin(text, first)));
    }
    let bare: Vec<_> = lines.iter().map(|line| line.trim_start()).collect();
    format!("{before}, {}{after}", bare.join(" "))
}

pub fn remove(text: &str, from: &Node, ix: usize) -> String {
    let all = &from.children;
    let (start, end) = match ix {
        _ if all.len() == 1 => (from.start + 1, from.end - 1),
        0 => (all[0].from, all[1].from),
        _ => (all[ix - 1].end, all[ix].end),
    };
    format!("{}{}", &text[..start], &text[end..])
}
