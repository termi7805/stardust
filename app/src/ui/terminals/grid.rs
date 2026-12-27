use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, BorderStyle, Bounds, ElementId, ElementInputHandler, Entity, Focusable, FontFeatures,
    FontStyle, FontWeight, GlobalElementId, InspectorElementId, LayoutId, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Size as Area, StrikethroughStyle, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, outline, point, prelude::*, px, relative, size,
};

use super::view::TerminalView;
use crate::{
    terminal::{
        Size,
        screen::{Cursor, Ink, Piece, Screen},
    },
    theme::*,
};

const THUMB: Pixels = px(4.);

#[derive(Clone, Copy)]
pub struct Layout {
    pub origin: Point<Pixels>,
    pub cell: Area<Pixels>,
    pub size: Size,
}

impl Layout {
    pub fn corner(&self, row: usize, column: usize) -> Point<Pixels> {
        self.origin + point(self.cell.width * column as f32, self.cell.height * row as f32)
    }

    pub fn cell_at(&self, at: Point<Pixels>) -> (usize, usize, bool) {
        let place = at - self.origin;
        let column = (place.x / self.cell.width).max(0.);
        let row = (place.y / self.cell.height).max(0.) as usize;
        let last = usize::from(self.size.columns) - 1;
        let row = row.min(usize::from(self.size.rows) - 1);
        match column as usize {
            column if column > last => (row, last, true),
            whole => (row, whole, column.fract() >= 0.5),
        }
    }

    pub fn beyond(&self, at: Point<Pixels>) -> i32 {
        let bottom = self.corner(self.size.rows.into(), 0).y;
        match at.y {
            y if y < self.origin.y => 1,
            y if y > bottom => -1,
            _ => 0,
        }
    }
}

pub struct Grid(pub Entity<TerminalView>);

pub struct Painted {
    layout: Layout,
    fills: Vec<PaintQuad>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Vec<PaintQuad>,
    above: Vec<(Point<Pixels>, ShapedLine)>,
}

struct Pen<'a> {
    layout: Layout,
    font_size: Pixels,
    window: &'a mut Window,
}

impl Pen<'_> {
    fn shape(&self, piece: &Piece) -> (Point<Pixels>, ShapedLine, usize) {
        let Ink { color, bold, italic, underline, wavy, strike } = piece.ink;
        let mut font = self.window.text_style().font();
        font.features = FontFeatures::disable_ligatures();
        font.weight = if bold { FontWeight::BOLD } else { FontWeight::NORMAL };
        font.style = if italic { FontStyle::Italic } else { FontStyle::Normal };
        let color = color.into();
        let run = TextRun {
            len: piece.text.len(),
            font,
            color,
            background_color: None,
            underline: underline.then_some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.),
                wavy,
            }),
            strikethrough: strike
                .then_some(StrikethroughStyle { color: Some(color), thickness: px(1.) }),
        };
        let cells = if piece.wide { 2 } else { piece.text.chars().count() };
        let width = self.layout.cell.width * if piece.wide { 2. } else { 1. };
        let text = SharedString::from(piece.text.clone());
        let line = self.window.text_system().shape_line(text, self.font_size, &[run], Some(width));
        (self.layout.corner(0, piece.column), line, cells)
    }

    fn place(&self, row: usize, piece: &Piece) -> (Point<Pixels>, ShapedLine) {
        let (at, line, _) = self.shape(piece);
        (at + point(px(0.), self.layout.cell.height * row as f32), line)
    }

    fn block(&self, row: usize, column: usize, cells: usize) -> Bounds<Pixels> {
        let scale = self.window.scale_factor();
        let snap = |x: Pixels| px((f32::from(x) * scale).round() / scale);
        let start = self.layout.corner(row, column);
        let end = self.layout.corner(row + 1, column + cells);
        let (start, end) = (point(snap(start.x), snap(start.y)), point(snap(end.x), snap(end.y)));
        Bounds::from_corners(start, end)
    }

    fn cursor(
        &self,
        screen: &Screen,
        cursor: Cursor,
        focused: bool,
    ) -> (Vec<PaintQuad>, Option<Piece>) {
        let whole = self.block(cursor.row, cursor.column, 1 + usize::from(cursor.wide));
        let color = COLOR_ACCENT_CERENKOV;
        let shape = if focused { cursor.shape } else { CursorShape::HollowBlock };
        match shape {
            CursorShape::Block => {
                let under = screen.under(cursor).map(|mut piece| {
                    piece.ink.color = COLOR_TEXT_ON_ACCENT;
                    piece
                });
                (vec![fill(whole, color)], under)
            }
            CursorShape::Beam => {
                let bar = Bounds::new(whole.origin, size(px(2.), whole.size.height));
                (vec![fill(bar, color)], None)
            }
            CursorShape::Underline => {
                let bottom = whole.bottom_left() - point(px(0.), px(2.));
                let bar = Bounds::new(bottom, size(whole.size.width, px(2.)));
                (vec![fill(bar, color)], None)
            }
            CursorShape::HollowBlock => {
                (vec![outline(whole, fade(color, 0.7), BorderStyle::Solid)], None)
            }
            CursorShape::Hidden => (vec![], None),
        }
    }

    fn thumb(&self, screen: &Screen, bounds: Bounds<Pixels>) -> Option<PaintQuad> {
        if screen.above == 0 {
            return None;
        }
        let rows = screen.rows.len() as f32;
        let whole = rows + screen.history as f32;
        let height = bounds.size.height;
        let tall = (height * (rows / whole)).max(px(18.));
        let top = (height - tall) * (1. - screen.above as f32 / screen.history.max(1) as f32);
        let at = point(bounds.right() + px(8.), bounds.top() + top);
        let thumb = Bounds::new(at, size(THUMB, tall));
        Some(fill(thumb, COLOR_BORDER_ACTIVE).corner_radii(THUMB / 2.))
    }
}

impl Element for Grid {
    type RequestLayoutState = ();
    type PrepaintState = Option<Painted>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Painted> {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let text = window.text_system();
        let font = text.resolve_font(&style.font());
        let wide = text.advance(font, font_size, 'm').map_or(font_size * 0.6, |area| area.width);
        let tall = (text.ascent(font, font_size) + text.descent(font, font_size).abs()).ceil();
        let cell = size(wide, tall.max(font_size));
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let size = Size::fitting(width, height, (cell.width.into(), cell.height.into()));
        let layout = Layout { origin: bounds.origin, cell, size };
        let view = self.0.read(cx);
        view.fit(size);
        let screen = view.screen()?;
        let marked = view.marked().to_owned();
        let focused = view.focus_handle(cx).is_focused(window) && window.is_window_active();
        let pen = Pen { layout, font_size, window };
        let mut fills = vec![];
        let mut lines = vec![];
        for (row, read) in screen.rows.iter().enumerate() {
            let blocks = read.fills.iter();
            fills.extend(blocks.map(|(at, len, color)| fill(pen.block(row, *at, *len), *color)));
            lines.extend(read.pieces.iter().map(|piece| pen.place(row, piece)));
        }
        fills.extend(pen.thumb(&screen, bounds));
        let (mut cursor, mut above) = (vec![], vec![]);
        if let Some(at) = screen.cursor {
            let (quads, under) = pen.cursor(&screen, at, focused);
            cursor = quads;
            above.extend(under.map(|piece| pen.place(at.row, &piece)));
            if !marked.is_empty() {
                let ink = Ink { color: COLOR_TEXT_PRIMARY, underline: true, ..Ink::default() };
                let piece = Piece { column: at.column, text: marked, wide: false, ink };
                let cells = piece.text.chars().count();
                cursor = vec![fill(pen.block(at.row, at.column, cells), COLOR_SURFACE_HOVER)];
                above = vec![pen.place(at.row, &piece)];
            }
        }
        Some(Painted { layout, fills, lines, cursor, above })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Option<Painted>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(Painted { layout, fills, lines, cursor, above }) = painted.take() else { return };
        let focus = self.0.focus_handle(cx);
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let tall = layout.cell.height;
        fills.into_iter().for_each(|quad| window.paint_quad(quad));
        for (at, line) in lines {
            let _ = line.paint(at, tall, TextAlign::Left, None, window, cx);
        }
        cursor.into_iter().for_each(|quad| window.paint_quad(quad));
        for (at, line) in above {
            let _ = line.paint(at, tall, TextAlign::Left, None, window, cx);
        }
        self.0.update(cx, |view, _| view.layout = Some(layout));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_of_the_window_is_a_cell() {
        let layout = Layout {
            origin: point(px(10.), px(20.)),
            cell: size(px(8.), px(16.)),
            size: Size { rows: 3, columns: 10, cell: (8, 16) },
        };
        let at = |x: f32, y: f32| layout.cell_at(point(px(x), px(y)));
        assert_eq!(at(10., 20.), (0, 0, false));
        assert_eq!(at(23., 37.), (1, 1, true));
        assert_eq!(at(0., 0.), (0, 0, false));
        assert_eq!(at(900., 900.), (2, 9, true));
        assert_eq!(layout.beyond(point(px(0.), px(5.))), 1);
        assert_eq!(layout.beyond(point(px(0.), px(69.))), -1);
        assert_eq!(layout.beyond(point(px(0.), px(30.))), 0);
    }
}
