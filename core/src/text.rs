/// Carácter invisible o que altera el orden del texto: puede hacer que una persona apruebe algo
/// distinto de lo que lee, así que siempre se muestra marcado. Incluye los de control salvo `\n`
/// y `\t`, que cada vista trata a su manera.
pub fn is_deceptive(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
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
}
