use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
pub use stardust_core::text::reveal;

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

pub fn visible_line(s: &str) -> String {
    reveal(s).replace(['\n', '\t'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visible_line_is_one_line() {
        assert_eq!(visible_line("a\nb\x1b\tc"), "a b‹U+001B› c");
    }

    #[test]
    fn clip_respects_characters() {
        assert_eq!(clip("ñññ", 3), "ñ…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip_start("ñññ", 3), "…ñ");
        assert_eq!(clip_start("abc", 3), "abc");
    }
}
