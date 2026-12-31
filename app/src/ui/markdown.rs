pub mod document;
mod html;
pub mod pictures;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{Div, FontWeight, div, prelude::*, relative};

use super::{
    inline::{Goal, Inline, paint, parse},
    select::{Join, Piece, Pieces, Selectable},
    widgets::*,
};
use crate::{files::Root, theme::*};

const SAID_TITLE: u8 = 3;

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Bullet,
    Number(u64),
    Task(bool),
    Note(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Layer {
    Quote,
    Item { mark: Mark, depth: usize, first: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ends {
    pub first: bool,
    pub last: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Side {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Pixels(f32),
    Share(f32),
}

impl Length {
    fn read(text: &str) -> Option<Self> {
        let text = text.trim();
        let (number, share) = match text.strip_suffix('%') {
            Some(number) => (number, true),
            None => (text.strip_suffix("px").unwrap_or(text), false),
        };
        let number: f32 = number.trim_end().parse().ok()?;
        let number = Some(number).filter(|n| (0.1..=16_384.).contains(n))?;
        Some(if share { Self::Share(number.min(100.) / 100.) } else { Self::Pixels(number) })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub path: PathBuf,
    pub alt: String,
    pub size: [Option<Length>; 2],
    pub goal: Option<Goal>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub head: bool,
    pub ends: Ends,
    pub columns: Arc<[(f32, Side)]>,
    pub cells: Vec<Inline>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Title(u8),
    Text,
    Small,
    Html,
    Code { label: Option<String>, ends: Ends },
    Rule,
    Pictures(Vec<Shot>),
    Row(Row),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub inline: Inline,
    pub layers: Vec<Layer>,
    pub join: Join,
    pub side: Side,
}

impl Ends {
    pub const BOTH: Self = Self { first: true, last: true };
}

impl Mark {
    fn shown(&self) -> String {
        match self {
            Self::Bullet => "•".into(),
            Self::Number(n) => format!("{n}."),
            Self::Task(_) => String::new(),
            Self::Note(name) => format!("[{name}]"),
        }
    }

    fn written(&self) -> String {
        match self {
            Self::Bullet => "- ".into(),
            Self::Number(n) => format!("{n}. "),
            Self::Task(done) => format!("- [{}] ", if *done { 'x' } else { ' ' }),
            Self::Note(name) => format!("[^{name}]: "),
        }
    }
}

impl Layer {
    fn written(&self) -> String {
        match self {
            Self::Quote => "> ".into(),
            Self::Item { mark, depth, first } => {
                let mark = mark.written();
                let mark = if *first { mark } else { " ".repeat(mark.chars().count()) };
                format!("{}{mark}", " ".repeat(*depth))
            }
        }
    }
}

impl Block {
    pub fn pieces(&self) -> usize {
        match &self.kind {
            Kind::Rule | Kind::Pictures(_) => 0,
            Kind::Row(row) => row.cells.len(),
            _ => 1,
        }
    }

    pub fn into_pieces(self) -> Vec<Piece> {
        let mut lead = match self.join {
            Join::Same => String::new(),
            Join::Break | Join::Line | Join::Cell => {
                self.layers.iter().map(Layer::written).collect()
            }
        };
        let mut join = self.join;
        let mut piece = |inline: Inline| Piece {
            lead: std::mem::take(&mut lead),
            text: inline.text,
            join: std::mem::replace(&mut join, Join::Cell),
        };
        match self.kind {
            Kind::Rule | Kind::Pictures(_) => vec![],
            Kind::Row(row) => row.cells.into_iter().map(piece).collect(),
            _ => vec![piece(self.inline)],
        }
    }
}

pub fn said(text: &str, root: Option<&Path>) -> Vec<Block> {
    let mut blocks = vec![];
    let mut code: Option<(&str, String, Join)> = None;
    let mut gap = Join::Line;
    let fence = |(label, code, join): (&str, String, Join)| {
        let inline = Inline { text: code.trim_end().to_owned(), ..Inline::default() };
        let kind = Kind::Code { label: Some(label.to_owned()), ends: Ends::BOTH };
        Block { kind, inline, layers: vec![], join, side: Side::Left }
    };
    for line in text.trim().lines() {
        let start = line.trim_start();
        if start.starts_with("```") {
            match code.take() {
                Some(done) => blocks.push(fence(done)),
                None => {
                    let label = start.trim_start_matches('`');
                    code = Some((label, String::new(), std::mem::replace(&mut gap, Join::Line)));
                }
            }
        } else if let Some((_, code, _)) = &mut code {
            code.push_str(line);
            code.push('\n');
        } else if start.is_empty() {
            gap = Join::Break;
        } else {
            let title = line.trim_start_matches('#').strip_prefix(' ');
            let title = title.filter(|_| line.starts_with('#'));
            let item = start.strip_prefix("- ").or(start.strip_prefix("* "));
            let depth = line.len() - start.len();
            let (kind, layers, text) = match (title, item) {
                (Some(title), _) => (Kind::Title(SAID_TITLE), vec![], title),
                (None, Some(item)) => {
                    let layer = Layer::Item { mark: Mark::Bullet, depth, first: true };
                    (Kind::Text, vec![layer], item)
                }
                (None, None) => (Kind::Text, vec![], line),
            };
            let join = std::mem::replace(&mut gap, Join::Line);
            let inline = paint(&parse(text, root));
            blocks.push(Block { kind, inline, layers, join, side: Side::Left });
        }
    }
    blocks.extend(code.map(fence));
    blocks
}

pub fn draw(block: &Block, pieces: &mut Pieces, root: Option<&Root>) -> Div {
    let inside = within(block, pieces, root);
    wrap(&block.layers, inside)
}

pub fn wrap(layers: &[Layer], inside: Div) -> Div {
    layers.iter().rev().fold(inside, |inside, layer| match layer {
        Layer::Quote => div()
            .pl_3()
            .border_l_2()
            .border_color(COLOR_BORDER_STRONG)
            .text_color(COLOR_TEXT_MUTED)
            .child(inside),
        Layer::Item { mark, depth, first } => {
            let sign = match (mark, first) {
                (Mark::Task(done), true) => div().pt(px(4.)).child(tick(*done)),
                (Mark::Task(_), false) => div().w(px(TICK)),
                (mark, true) => div().child(mark.shown()),
                (mark, false) => div().invisible().child(mark.shown()),
            };
            let sign = sign.flex_none().text_color(COLOR_SYNTAX_COMMENT);
            let item = div().flex_1().min_w_0().child(inside);
            div().pl(px(4. + *depth as f32 * 6.)).flex().gap_2().child(sign).child(item)
        }
    })
}

const TICK: f32 = 14.;

fn tick(done: bool) -> Div {
    div()
        .size(px(TICK))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if done { COLOR_ACCENT_CERENKOV } else { COLOR_SYNTAX_COMMENT })
        .when(done, |d| d.bg(COLOR_ACCENT_CERENKOV))
        .when(done, |d| d.child(glyph("check", 11., COLOR_TEXT_ON_ACCENT)))
}

fn written(inline: &Inline, side: Side, pieces: &mut Pieces, root: Option<&Root>) -> Selectable {
    let text = pieces.add(inline.text.clone(), inline.styles.clone()).icons(inline.icons.clone());
    text.links(inline.links.clone(), root).side(side)
}

fn aligned(side: Side) -> Div {
    match side {
        Side::Left => div(),
        Side::Center => div().w_full().text_center(),
        Side::Right => div().w_full().text_right(),
    }
}

pub fn within(block: &Block, pieces: &mut Pieces, root: Option<&Root>) -> Div {
    let (inline, side) = (&block.inline, block.side);
    match &block.kind {
        Kind::Code { label, ends } => {
            let text = pieces.add(inline.text.clone(), inline.styles.clone());
            let text = match label {
                Some(label) => text.code(label),
                None => text,
            };
            boxed()
                .px_4()
                .rounded(px(RADIUS_NODE_CARD))
                .when(!ends.first, |d| d.pt_0().rounded_t(px(0.)))
                .when(!ends.last, |d| d.pb_0().rounded_b(px(0.)))
                .font_family(mono())
                .text_size(code_text())
                .line_height(code_row())
                .child(text)
        }
        Kind::Title(level) => {
            let (size, line) = match level {
                1 => (24., 32.),
                2 => (20., 28.),
                _ => (16., 22.),
            };
            let title = aligned(side).pt_1().font_weight(FontWeight::SEMIBOLD).text_size(px(size));
            let title = title.when(size > 16., |d| d.line_height(px(line)));
            title.child(written(inline, side, pieces, root))
        }
        Kind::Text => aligned(side).child(written(inline, side, pieces, root)),
        Kind::Small => aligned(side)
            .text_size(SMALL)
            .line_height(px(18.))
            .text_color(COLOR_TEXT_MUTED)
            .child(written(inline, side, pieces, root)),
        Kind::Html => muted()
            .font_family(mono())
            .text_size(code_small())
            .line_height(code_row())
            .child(written(inline, Side::Left, pieces, root)),
        Kind::Rule => div().py_2().child(div().h(px(1.)).bg(COLOR_BORDER_STRONG)),
        Kind::Row(row) => table_row(row, pieces, root),
        Kind::Pictures(_) => div(),
    }
}

fn table_row(row: &Row, pieces: &mut Pieces, root: Option<&Root>) -> Div {
    let round = px(RADIUS_PANEL_CONTROL);
    let cells = row.cells.iter().zip(row.columns.iter()).enumerate();
    let cells = cells.map(|(ix, (cell, (share, side)))| {
        div()
            .w(relative(*share))
            .min_w_0()
            .overflow_hidden()
            .px_2p5()
            .py_1p5()
            .when(ix > 0, |d| d.border_l_1().border_color(COLOR_BORDER_SUBTLE))
            .child(aligned(*side).child(written(cell, *side, pieces, root)))
    });
    div()
        .flex()
        .text_size(TEXT)
        .line_height(LINE)
        .border_x_1()
        .border_b_1()
        .border_color(COLOR_BORDER_STRONG)
        .when(row.ends.first, |d| d.border_t_1().rounded_t(round))
        .when(row.ends.last, |d| d.rounded_b(round))
        .when(row.head, |d| d.bg(COLOR_SURFACE_PANEL).font_weight(FontWeight::SEMIBOLD))
        .children(cells)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_splits_into_the_blocks_it_shows() {
        let text =
            "# Hecho\n\nEl **token** dura `10`\n  - uno\n```rust\nfn a() {}\n\n  b\n```\nfin";
        let shown: Vec<_> = said(text, None)
            .into_iter()
            .map(|block| {
                let kind = block.kind.clone();
                let Ok([piece]) = <[Piece; 1]>::try_from(block.into_pieces()) else { panic!() };
                (kind, piece.lead, piece.text, piece.join)
            })
            .collect();
        let code = || Kind::Code { label: Some("rust".into()), ends: Ends::BOTH };
        let expected = [
            (Kind::Title(3), "", "Hecho", Join::Line),
            (Kind::Text, "", "El token dura 10", Join::Break),
            (Kind::Text, "  - ", "uno", Join::Line),
            (code(), "", "fn a() {}\n\n  b", Join::Line),
            (Kind::Text, "", "fin", Join::Line),
        ];
        let expected = expected.map(|(k, lead, text, j)| (k, lead.into(), text.into(), j));
        assert_eq!(shown, expected);
    }

    #[test]
    fn an_answer_half_received_never_panics() {
        let text =
            "# ñ\n\n- **日** `本\n```rust\nfn é() {}\n```\n[a](https://ñ.example) 🚀\n\n#\n- ";
        for (end, _) in text.char_indices() {
            said(&text[..end], Some(Path::new("/p")));
        }
    }
}
