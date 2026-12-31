use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    sync::Arc,
};

use gpui::{Font, FontId, FontWeight, TextSystem, font};

use super::{super::inline::Inline, document::MOST_WIDE};
use crate::theme::{mono, sans};

const USUAL: f32 = 0.6;
const WIDE: f32 = 1.;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Plain,
    Bold,
    Mono,
}

struct Fonts {
    text: Arc<TextSystem>,
    ids: [FontId; 3],
}

pub struct Gauge {
    fonts: Option<Fonts>,
    usual: [[Cell<Option<f32>>; 128]; 3],
    known: RefCell<HashMap<(char, Face), f32>>,
}

impl Default for Gauge {
    fn default() -> Self {
        let usual = std::array::from_fn(|_| std::array::from_fn(|_| Cell::default()));
        Self { fonts: None, usual, known: RefCell::default() }
    }
}

impl fmt::Debug for Gauge {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Gauge")
    }
}

impl Gauge {
    pub fn new(text: Arc<TextSystem>) -> Self {
        let bold = Font { weight: FontWeight::SEMIBOLD, ..font(sans()) };
        let ids = [font(sans()), bold, font(mono())].map(|font| text.resolve_font(&font));
        Self { fonts: Some(Fonts { text, ids }), ..Self::default() }
    }

    fn width(&self, c: char, face: Face) -> f32 {
        let measure = || {
            let usual = if c.is_ascii() { USUAL } else { WIDE };
            let Some(Fonts { text, ids }) = &self.fonts else { return USUAL };
            let width = text.advance(ids[face as usize], gpui::px(100.), c);
            width.map_or(usual, |size| f32::from(size.width) / 100.)
        };
        if let Some(known) = self.usual[face as usize].get(c as usize) {
            return known.get().unwrap_or_else(|| {
                let width = measure();
                known.set(Some(width));
                width
            });
        }
        *self.known.borrow_mut().entry((c, face)).or_insert_with(measure)
    }

    pub fn widths(&self, line: &Inline, head: bool) -> (f32, f32) {
        let (mut least, mut most, mut word, mut whole) = (0_f32, 0_f32, 0., 0.);
        let mut styles = line.styles.iter().peekable();
        let mut chips = line.chips.iter().peekable();
        for (at, c) in line.text.char_indices() {
            styles.next_if(|(range, _)| range.end <= at);
            chips.next_if(|(range, _)| range.end <= at);
            let bold = styles
                .peek()
                .is_some_and(|(range, style)| range.contains(&at) && style.font_weight.is_some());
            let face = match chips.peek() {
                Some((range, _)) if range.contains(&at) => Face::Mono,
                _ if head || bold => Face::Bold,
                _ => Face::Plain,
            };
            let width = if c == '\n' { 0. } else { self.width(c, face) };
            whole += width;
            word = if c.is_ascii_whitespace() { 0. } else { word + width };
            (least, most) = (least.max(word), most.max(whole));
            if c == '\n' {
                whole = 0.;
            } else if most >= MOST_WIDE {
                break;
            }
        }
        (least, most)
    }
}
