//! Tratamiento de texto no fiable.

/// Corta a `max` bytes sin partir caracteres.
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    format!("{}…", &s[..s.floor_char_boundary(max)])
}

/// Hace visibles los controles, el bidi y los caracteres invisibles, para que el texto no pueda
/// mover el cursor ni aparentar otra cosa. Conserva saltos de línea y tabuladores.
pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let hidden = matches!(c,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
        if hidden || (c.is_control() && c != '\n' && c != '\t') {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Como [`visible`], en una sola línea: impide fingir líneas adicionales.
pub fn visible_line(s: &str) -> String {
    visible(s).replace(['\n', '\t'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sequences_become_visible() {
        assert_eq!(visible("a\x1b[2Jb\r\u{9b}c"), "a\\u{1b}[2Jb\\u{d}\\u{9b}c");
        assert_eq!(visible("x\u{202e}y\u{200b}"), "x\\u{202e}y\\u{200b}");
        assert_eq!(visible("ñ\t日本\n"), "ñ\t日本\n");
        assert_eq!(visible_line("a\nb"), "a b");
    }

    #[test]
    fn clip_respects_characters() {
        assert_eq!(clip("ñññ", 3), "ñ…");
        assert_eq!(clip("abc", 3), "abc");
    }
}
