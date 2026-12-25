use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use stardust_core::is_deceptive;

pub fn map_text<T: Clone + Serialize + DeserializeOwned>(
    value: &T,
    change: &dyn Fn(&str) -> String,
) -> T {
    fn walk(value: &mut Value, change: &dyn Fn(&str) -> String) {
        match value {
            Value::String(s) => *s = change(s),
            Value::Array(all) => all.iter_mut().for_each(|v| walk(v, change)),
            Value::Object(all) => all.values_mut().for_each(|v| walk(v, change)),
            _ => {}
        }
    }
    let changed = serde_json::to_value(value).and_then(|mut v| {
        walk(&mut v, change);
        serde_json::from_value(v)
    });
    changed.unwrap_or_else(|_| value.clone())
}

pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    format!("{}…", &s[..s.floor_char_boundary(max)])
}

pub fn clip_start(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    format!("…{}", &s[s.ceil_char_boundary(s.len() - max)..])
}

pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_deceptive(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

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
        assert_eq!(visible("a\u{2800}\u{fe01}\u{3164}"), "a\\u{2800}\\u{fe01}\\u{3164}");
        assert_eq!(visible("ñ\t日本\n"), "ñ\t日本\n");
        assert_eq!(visible_line("a\nb"), "a b");
    }

    #[test]
    fn clip_respects_characters() {
        assert_eq!(clip("ñññ", 3), "ñ…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip_start("ñññ", 3), "…ñ");
        assert_eq!(clip_start("abc", 3), "abc");
    }
}
