use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::cell::{Cell, Flags},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use gpui::Rgba;
use stardust_core::text::is_deceptive;

use crate::theme::*;

const ANSI: [u32; 16] = [
    0x2a3040, 0xf87171, 0x38d9a9, 0xf4c95d, 0x69b4ff, 0xc4a5fc, 0x5fd7e6, 0xd0d8e6, 0x76839b,
    0xff9b9b, 0x6ee7b7, 0xffdc8a, 0x9ccdff, 0xdac8ff, 0x9beaf5, 0xf3f6fb,
];
const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ink {
    pub color: Rgba,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wavy: bool,
    pub strike: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub column: usize,
    pub text: String,
    pub wide: bool,
    pub ink: Ink,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub pieces: Vec<Piece>,
    pub fills: Vec<(usize, usize, Rgba)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub wide: bool,
    pub shape: CursorShape,
}

pub struct Screen {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    pub above: usize,
    pub history: usize,
}

fn rgb([r, g, b]: [u8; 3]) -> Rgba {
    let part = |n: u8| f32::from(n) / 255.;
    Rgba { r: part(r), g: part(g), b: part(b), a: 1. }
}

fn bytes(color: Rgba) -> [u8; 3] {
    [color.r, color.g, color.b].map(|part| (part * 255.).round() as u8)
}

pub fn known(index: usize) -> [u8; 3] {
    let foreground = NamedColor::Foreground as usize;
    let background = NamedColor::Background as usize;
    match index {
        0..16 => {
            let [_, r, g, b] = ANSI[index].to_be_bytes();
            [r, g, b]
        }
        16..232 => {
            let n = index - 16;
            [n / 36, n / 6 % 6, n % 6].map(|level| LEVELS[level])
        }
        232..256 => [8 + 10 * (index - 232) as u8; 3],
        _ if index == background => bytes(COLOR_SURFACE_CHROME),
        _ if index == NamedColor::Cursor as usize => bytes(COLOR_ACCENT_CERENKOV),
        259..=266 => bytes(mix(rgb(known(index - 259)), COLOR_SURFACE_CHROME, 0.35)),
        _ if index == NamedColor::DimForeground as usize => bytes(COLOR_TEXT_MUTED),
        _ => {
            debug_assert!(index >= foreground);
            bytes(COLOR_TEXT_PRIMARY)
        }
    }
}

fn paint(color: Color) -> Rgba {
    rgb(match color {
        Color::Named(name) => known(name as usize),
        Color::Indexed(index) => known(index.into()),
        Color::Spec(color) => [color.r, color.g, color.b],
    })
}

fn colors(cell: &Cell) -> (Rgba, Option<Rgba>) {
    let plain = cell.bg == Color::Named(NamedColor::Background);
    let (front, back) = (paint(cell.fg), paint(cell.bg));
    let inverse = cell.flags.contains(Flags::INVERSE);
    let (front, back) = if inverse { (back, front) } else { (front, back) };
    let front = match cell.flags.contains(Flags::DIM) {
        true => mix(front, back, 0.35),
        false => front,
    };
    (front, (inverse || !plain).then_some(back))
}

fn ink(cell: &Cell, color: Rgba) -> Ink {
    let has = |flags| cell.flags.intersects(flags);
    Ink {
        color,
        bold: has(Flags::BOLD),
        italic: has(Flags::ITALIC),
        underline: has(Flags::ALL_UNDERLINES),
        wavy: has(Flags::UNDERCURL),
        strike: has(Flags::STRIKEOUT),
    }
}

pub fn is_misleading(c: char) -> bool {
    is_deceptive(c) && !matches!(c, '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{2800}')
}

fn joins(c: char) -> bool {
    matches!(c, ' '..='~' | '\u{a1}'..='\u{ac}' | '\u{ae}'..='\u{24f}' | '\u{2500}'..='\u{259f}')
}

impl Row {
    fn fill(&mut self, column: usize, color: Rgba) {
        match self.fills.last_mut() {
            Some((start, len, last)) if *start + *len == column && *last == color => *len += 1,
            _ => self.fills.push((column, 1, color)),
        }
    }

    fn write(&mut self, column: usize, cell: &Cell, color: Rgba) {
        let hidden = Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        let ink = ink(cell, color);
        let blank = matches!(cell.c, ' ' | '\t') && !ink.underline && !ink.strike;
        if cell.flags.intersects(hidden) || blank || is_misleading(cell.c) {
            return;
        }
        let marks = cell.zerowidth().unwrap_or_default();
        let marks = marks.iter().take(8).filter(|c| !is_misleading(**c));
        let marks: String = marks.collect();
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let c = if cell.c == '\t' { ' ' } else { cell.c };
        if joins(c) && marks.is_empty() && !wide {
            if let Some(last) = self.pieces.last_mut()
                && last.ink == ink
                && !last.wide
                && last.text.chars().all(joins)
            {
                let gap = column.checked_sub(last.column + last.text.chars().count());
                if gap == Some(0) || gap == Some(1) && !ink.underline && !ink.strike {
                    last.text.extend(gap.filter(|gap| *gap == 1).map(|_| ' '));
                    return last.text.push(c);
                }
            }
        }
        self.pieces.push(Piece { column, text: format!("{c}{marks}"), wide, ink });
    }
}

impl Screen {
    pub fn read<T: EventListener>(term: &Term<T>) -> Self {
        let grid = term.grid();
        let above = grid.display_offset();
        let selection = term.selection.as_ref().and_then(|selection| selection.to_range(term));
        let chosen = mix(COLOR_SURFACE_CHROME, COLOR_ACCENT_CERENKOV, 0.32);
        let columns = term.columns();
        let mut rows = Vec::with_capacity(term.screen_lines());
        for row in 0..term.screen_lines() {
            let line = Line(row as i32 - above as i32);
            let mut read = Row::default();
            for column in 0..columns {
                let cell = &grid[line][Column(column)];
                let (color, back) = colors(cell);
                let at = Point::new(line, Column(column));
                let picked = selection.is_some_and(|range| range.contains(at));
                if let Some(back) = if picked { Some(chosen) } else { back } {
                    read.fill(column, back);
                }
                let color = match picked && cell.flags.contains(Flags::INVERSE) {
                    true => COLOR_TEXT_PRIMARY,
                    false => color,
                };
                read.write(column, cell, color);
            }
            rows.push(read);
        }
        let content = term.renderable_content();
        let point = content.cursor.point;
        let row = usize::try_from(point.line.0 + above as i32).ok();
        let row = row.filter(|row| *row < rows.len());
        let seen = content.cursor.shape != CursorShape::Hidden;
        let cursor = row.filter(|_| seen).map(|row| Cursor {
            row,
            column: point.column.0,
            wide: grid[point].flags.contains(Flags::WIDE_CHAR),
            shape: content.cursor.shape,
        });
        Self { rows, cursor, above, history: grid.history_size() }
    }

    pub fn under(&self, cursor: Cursor) -> Option<Piece> {
        let Cursor { row, column, .. } = cursor;
        let pieces = &self.rows.get(row)?.pieces;
        let piece = pieces.iter().rev().find(|piece| piece.column <= column)?;
        if piece.column == column && !piece.text.chars().all(joins) {
            return Some(piece.clone());
        }
        let letter = piece.text.chars().nth(column - piece.column)?;
        let same = piece.text.chars().all(joins);
        same.then(|| Piece { column, text: letter.into(), ..piece.clone() })
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        event::VoidListener,
        term::Config,
        vte::ansi::{Processor, StdSyncHandler},
    };

    use super::*;
    use crate::terminal::Size;

    fn show(text: &str) -> Screen {
        let size = Size { rows: 3, columns: 20, cell: (8, 16) };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        Processor::<StdSyncHandler>::new().advance(&mut term, text.as_bytes());
        Screen::read(&term)
    }

    fn texts(screen: &Screen, row: usize) -> Vec<(usize, &str)> {
        screen.rows[row].pieces.iter().map(|p| (p.column, p.text.as_str())).collect()
    }

    #[test]
    fn letters_of_the_same_ink_go_together() {
        let screen = show("hola año \x1b[31mrojo\x1b[0m\r\n─┐ 日本 é");
        assert_eq!(texts(&screen, 0), [(0, "hola año"), (9, "rojo")]);
        assert_eq!(screen.rows[0].pieces[1].ink.color, rgb([0xf8, 0x71, 0x71]));
        assert_eq!(texts(&screen, 1), [(0, "─┐"), (3, "日"), (5, "本"), (8, "é")]);
        assert!(screen.rows[1].pieces[1].wide && !screen.rows[1].pieces[3].wide);
        let cursor = screen.cursor.unwrap();
        assert_eq!((cursor.row, cursor.column), (1, 9));
    }

    #[test]
    fn colors_are_the_ones_asked() {
        let screen = show("\x1b[48;2;1;2;3mab\x1b[0;7mc\x1b[0;38;5;196md\x1b[0;8moculto");
        let row = &screen.rows[0];
        assert_eq!(row.fills[0], (0, 2, rgb([1, 2, 3])));
        assert_eq!(row.fills[1], (2, 1, rgb(bytes(COLOR_TEXT_PRIMARY))));
        let last = row.pieces.last().unwrap();
        assert_eq!((last.text.as_str(), last.ink.color), ("d", rgb([255, 0, 0])));
        assert_eq!([known(16), known(231), known(255)], [[0; 3], [255; 3], [238; 3]]);
        assert_eq!(known(260), bytes(mix(rgb(known(1)), COLOR_SURFACE_CHROME, 0.35)));
    }

    #[test]
    fn hidden_letters_are_never_painted() {
        let screen = show("a\u{202e}b\u{200b}c");
        assert_eq!(texts(&screen, 0).concat_text(), "abc");
    }

    trait Whole {
        fn concat_text(&self) -> String;
    }

    impl Whole for Vec<(usize, &str)> {
        fn concat_text(&self) -> String {
            self.iter().map(|(_, text)| *text).collect()
        }
    }

    #[test]
    fn the_letter_under_the_cursor_is_known() {
        let screen = show("abc\x1b[2G");
        assert_eq!(screen.under(screen.cursor.unwrap()).unwrap().text, "b");
        let screen = show("abc");
        assert_eq!(screen.under(screen.cursor.unwrap()), None);
        assert_eq!(show("\x1b[?25l").cursor, None);
    }
}
