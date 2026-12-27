use std::ops::Range;

use regex::{Regex, RegexBuilder};

use super::inline::SLOT;

pub struct Finder(Regex);

impl Finder {
    pub fn new(query: &str) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        RegexBuilder::new(&regex::escape(query)).case_insensitive(true).build().ok().map(Self)
    }

    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        let slots: Vec<_> = text.match_indices(SLOT).enumerate().collect();
        if slots.is_empty() {
            return self.0.find_iter(text).map(|found| found.range()).collect();
        }
        let wide = SLOT.len_utf8();
        let cuts: Vec<_> = slots.into_iter().map(|(ix, (at, _))| at - ix * wide).collect();
        let start = |at: usize| at + wide * cuts.partition_point(|cut| *cut <= at);
        let end = |at: usize| at + wide * cuts.partition_point(|cut| *cut < at);
        let plain = text.replace(SLOT, "");
        self.0.find_iter(&plain).map(|found| start(found.start())..end(found.end())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(query: &str, text: &'a str) -> Vec<&'a str> {
        let ranges = Finder::new(query).unwrap().find(text);
        ranges.into_iter().map(|range| &text[range]).collect()
    }

    #[test]
    fn text_is_found_as_it_reads_whatever_its_case() {
        assert_eq!(found("año", "Año (a.b) AÑO"), ["Año", "AÑO"]);
        assert_eq!(found("(A.B)", "Año (a.b) a+b"), ["(a.b)"]);
        assert!(Finder::new("").is_none());
    }

    #[test]
    fn the_room_of_an_icon_does_not_split_what_is_read() {
        let text = format!("Mira {SLOT}{SLOT}app.ts y {SLOT}{SLOT}src");
        assert_eq!(found("app", &text), ["app"]);
        assert_eq!(found("mira app.ts y", &text), [format!("Mira {SLOT}{SLOT}app.ts y")]);
        assert_eq!(found("mira ", &text), ["Mira "]);
        assert_eq!(found("y src", &text), [format!("y {SLOT}{SLOT}src")]);
    }
}
