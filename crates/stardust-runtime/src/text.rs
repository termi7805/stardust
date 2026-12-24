//! Neutraliza la salida no fiable antes de guardarla o mostrarla.

/// Longitud máxima de una línea de log. Con `protocol::MAX_LOG_LINES` líneas y todo escapado en
/// JSON, la respuesta sigue cabiendo en `protocol::MAX_LINE_BYTES`.
pub const MAX_LINE: usize = 2000;

/// Controles, bidi e invisibles: pueden mover el cursor u ocultar o reordenar el texto.
fn is_deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

/// Conserva `\n` y `\t` y hace visible lo demás, para que quien revisa un diff lo vea.
pub fn reveal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            '\r' => out.push('␍'),
            c if is_deceptive(c) => out.push_str(&format!("⟨U+{:04X}⟩", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Como [`reveal`], pero quita antes las secuencias ANSI, que en un log solo son ruido.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                chars.next_if(|c| ('@'..='~').contains(c));
            }
            // OSC: solo se quita el inicio; el contenido queda como texto inofensivo.
            Some(']') => {
                chars.next();
            }
            _ => {
                chars.next_if(|c| ('0'..='~').contains(c));
            }
        }
    }
    reveal(&out)
}

/// Una sola línea limpia de `max` bytes como mucho.
pub fn one_line(text: &str, max: usize) -> String {
    // Se recorta antes para no limpiar megabytes que se van a descartar.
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

/// Separa líneas de un flujo de bytes sin acumular más de `max`.
pub struct Lines {
    buf: Vec<u8>,
    max: usize,
    /// Las líneas demasiado largas se parten en trozos (`true`) o se descartan enteras.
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

/// Dónde cortar para no partir un carácter UTF-8 en dos trozos.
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
    fn neutralizes_ansi_controls_and_bidi() {
        assert_eq!(clean("\u{1b}[31;1mrojo\u{1b}[0m\u{1b}[2J"), "rojo");
        assert_eq!(clean("a\u{1b}]0;título\u{7}b"), "a0;título⟨U+0007⟩b");
        assert_eq!(clean("a\u{202e}b\rc\u{9b}31m"), "a⟨U+202E⟩b␍c⟨U+009B⟩31m");
        assert_eq!(reveal("+\tx\u{2066}\u{1b}[8m\n"), "+\tx⟨U+2066⟩⟨U+001B⟩[8m\n");
        // Quitar una secuencia no puede formar otra.
        assert!(!clean("\u{1b}\u{1b}[31m[31m").contains('\u{1b}'));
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
