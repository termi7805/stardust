pub fn is_deceptive(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

pub fn reveal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\r' => out.push('␍'),
            c if is_deceptive(c) => out.push_str(&format!("‹U+{:04X}›", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn clean(text: &str) -> String {
    reveal(&without_ansi(text))
}

pub fn short(s: &str, max: usize) -> String {
    let mut out = clean(s.trim_end_matches(['\r', '\n'])).replace('\t', "    ");
    if let Some((cut, _)) = out.char_indices().nth(max) {
        let rest = out[cut..].chars().count();
        out.truncate(cut);
        out += &format!("… [+{rest}]");
    }
    out
}

fn without_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let intro = match c {
            '\u{1b}' => chars.next_if(|c| !matches!(c, '\n' | '\u{1b}')),
            '\u{9b}' => Some('['),
            c => {
                out.push(c);
                continue;
            }
        };
        match intro {
            Some('[') => {
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                chars.next_if(|c| ('@'..='~').contains(c));
            }
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    if matches!(c, '\u{7}' | '\u{9c}')
                        || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()
                    {
                        break;
                    }
                }
            }
            Some('(' | ')' | '#' | '%') => _ = chars.next_if(|c| *c != '\n'),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_invisible_but_not_ordinary_text() {
        for c in [
            '\u{1b}',
            '\r',
            '\u{202E}',
            '\u{2066}',
            '\u{200D}',
            '\u{FE01}',
            '\u{3164}',
            '\u{E0101}',
        ] {
            assert!(is_deceptive(c), "{c:?}");
        }
        assert!(!"añadir → «ok»\t漢字 🚀\n".chars().any(is_deceptive));
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(reveal("/*\u{202e} } \u{2066}if"), "/*‹U+202E› } ‹U+2066›if");
        assert_eq!(reveal("pass\u{200b}word\u{e0041}"), "pass‹U+200B›word‹U+E0041›");
        assert_eq!(reveal("+\tx\u{1b}[8m\r\n"), "+\tx‹U+001B›[8m␍\n");
        assert_eq!(reveal("ñandú 日本 ✓"), "ñandú 日本 ✓");
    }

    #[test]
    fn terminal_sequences_disappear_but_never_take_the_next_line() {
        for (raw, cleaned) in [
            ("\u{1b}[31;1mrojo\u{1b}[0m\u{1b}[2J", "rojo"),
            ("a\u{1b}]0;título\u{7}b\u{1b}]8;;x\u{1b}\\c", "abc"),
            ("a\u{1b}]0;sin fin\nb", "a\nb"),
            ("a\u{1b}[31\nb\u{1b}", "a\nb"),
            ("a\u{202e}b\rc\u{9b}31md", "a‹U+202E›b␍cd"),
            ("\u{1b}(Bok\u{1b}=", "ok"),
        ] {
            assert_eq!(clean(raw), cleaned, "{raw:?}");
        }
        assert!(!clean("\u{1b}\u{1b}[31m[31m").contains('\u{1b}'));
    }
}
