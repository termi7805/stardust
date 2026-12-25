pub use stardust_core::text::{clean, reveal};

pub const MAX_LINE: usize = 2000;

pub fn one_line(text: &str, max: usize) -> String {
    let line = text.trim_start().lines().next().unwrap_or_default();
    truncate(clean(truncated(line, max * 4)).replace('\t', " "), max)
}

fn truncated(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

pub fn truncate(mut s: String, max: usize) -> String {
    if s.len() > max {
        s.truncate(s.floor_char_boundary(max.saturating_sub('…'.len_utf8())));
        s.push('…');
    }
    s
}

pub struct Lines {
    buf: Vec<u8>,
    max: usize,
    split: bool,
    discarding: bool,
}

pub enum Line {
    Text(Vec<u8>),
    Discarded,
}

impl Lines {
    pub fn new(max: usize, split: bool) -> Self {
        Self { buf: vec![], max, split, discarding: false }
    }

    pub fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<Line>) {
        while !bytes.is_empty() {
            let newline = bytes.iter().position(|b| *b == b'\n');
            let end = newline.unwrap_or(bytes.len());
            if self.discarding {
                self.discarding = newline.is_none();
            } else {
                let take = end.min(self.max - self.buf.len());
                self.buf.extend_from_slice(&bytes[..take]);
                if take < end {
                    if self.split {
                        let rest = self.buf.split_off(char_cut(&self.buf));
                        out.push(Line::Text(std::mem::replace(&mut self.buf, rest)));
                        bytes = &bytes[take..];
                        continue;
                    }
                    self.buf = vec![];
                    out.push(Line::Discarded);
                    self.discarding = newline.is_none();
                } else if newline.is_some() {
                    out.push(Line::Text(std::mem::take(&mut self.buf)));
                }
            }
            bytes = &bytes[newline.map_or(bytes.len(), |n| n + 1)..];
        }
    }

    pub fn finish(&mut self, out: &mut Vec<Line>) {
        if !self.buf.is_empty() {
            out.push(Line::Text(std::mem::take(&mut self.buf)));
        }
    }
}

fn char_cut(buf: &[u8]) -> usize {
    match buf.utf8_chunks().last() {
        Some(last) if (1..4).contains(&last.invalid().len()) && buf.len() > 4 => {
            buf.len() - last.invalid().len()
        }
        _ => buf.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_clean_and_bounded() {
        assert_eq!(one_line("\n  ls\tx\nrm", 50), "ls x");
        assert_eq!(truncate("ñññ".into(), 5), "ñ…");
    }

    fn collect(mut lines: Lines, chunks: &[&[u8]]) -> Vec<Option<String>> {
        let mut out = vec![];
        for chunk in chunks {
            lines.feed(chunk, &mut out);
        }
        lines.finish(&mut out);
        out.into_iter()
            .map(|l| match l {
                Line::Text(b) => Some(String::from_utf8(b).unwrap()),
                Line::Discarded => None,
            })
            .collect()
    }

    #[test]
    fn lines_are_bounded() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            collect(Lines::new(5, true), &[b"ab\nc", b"d\n\n", "añoñ12".as_bytes()]),
            [some("ab"), some("cd"), some(""), some("año"), some("ñ12")]
        );
        assert_eq!(
            collect(Lines::new(5, false), &[b"123456", b"789\nok\n1234567\nfin"]),
            [None, some("ok"), None, some("fin")]
        );
        assert_eq!(
            collect(Lines::new(5, false), &[b"12345\n12345"]),
            [some("12345"), some("12345")]
        );
    }
}
