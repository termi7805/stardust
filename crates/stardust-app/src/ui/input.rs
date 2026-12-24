//! Campo de texto de una o varias líneas. Parte del ejemplo `input` de GPUI (Apache-2.0).

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad,
    Pixels, Point, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWord,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Newline,
        Paste,
        Cut,
        Copy,
    ]
);

pub fn init(cx: &mut App) {
    let input = Some("TextInput");
    let area = Some("TextArea");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, input),
        KeyBinding::new("delete", Delete, input),
        KeyBinding::new("ctrl-backspace", DeleteWord, input),
        KeyBinding::new("left", Left, input),
        KeyBinding::new("right", Right, input),
        KeyBinding::new("shift-left", SelectLeft, input),
        KeyBinding::new("shift-right", SelectRight, input),
        KeyBinding::new("ctrl-a", SelectAll, input),
        KeyBinding::new("home", Home, input),
        KeyBinding::new("end", End, input),
        KeyBinding::new("ctrl-v", Paste, input),
        KeyBinding::new("ctrl-c", Copy, input),
        KeyBinding::new("ctrl-x", Cut, input),
        KeyBinding::new("up", Up, area),
        KeyBinding::new("down", Down, area),
        KeyBinding::new("enter", Newline, area),
    ]);
}

const MAX_BYTES: usize = 64 * 1024;
const LINE_H: Pixels = LINE;

pub struct Changed;

pub struct TextInput {
    focus: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    /// Líneas visibles, o el máximo si es `bare`, que crece con el texto. Con más de una, Intro inserta un salto y el texto se ajusta al ancho.
    rows: usize,
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    layout: Option<Layout>,
    scroll: Point<Pixels>,
    selecting: bool,
    /// Sin borde ni fondo: los pone quien lo contiene.
    bare: bool,
}

impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, rows: usize, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            rows,
            selection: 0..0,
            reversed: false,
            marked: None,
            layout: None,
            scroll: Point::default(),
            selecting: false,
            bare: false,
        }
    }

    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.selection = self.content.len()..self.content.len();
        self.reversed = false;
        self.marked = None;
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn multiline(&self) -> bool {
        self.rows > 1
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selection.start } else { self.selection.end }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let anchor = if self.reversed { self.selection.end } else { self.selection.start };
        self.reversed = offset < anchor;
        self.selection = offset.min(anchor)..offset.max(anchor);
        cx.notify();
    }

    fn previous(&self, offset: usize) -> usize {
        let before = self.content[..offset].grapheme_indices(true).next_back();
        before.map_or(0, |(i, _)| i)
    }

    fn next(&self, offset: usize) -> usize {
        offset + self.content[offset..].graphemes(true).next().map_or(0, str::len)
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selection.is_empty() {
            self.previous(self.cursor())
        } else {
            self.selection.start
        };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to =
            if self.selection.is_empty() { self.next(self.cursor()) } else { self.selection.end };
        self.move_to(to, cx);
    }

    fn vertical(&mut self, rows: f32, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else { return };
        let mut at = layout.position(self.cursor());
        at.y += LINE_H * (rows + 0.5);
        let to = if at.y < px(0.) { 0 } else { self.valid(layout.index(at)) };
        self.move_to(to, cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let start = self.content[..self.cursor()].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor();
        let end = self.content[cursor..].find('\n').map_or(self.content.len(), |i| cursor + i);
        self.move_to(end, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = 0..self.content.len();
        self.reversed = false;
        cx.notify();
    }

    fn delete_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            self.select_to(offset, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word(&mut self, _: &DeleteWord, window: &mut Window, cx: &mut Context<Self>) {
        let before = &self.content[..self.cursor()];
        let word = before.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let word = (word..=before.len()).find(|&i| before.is_char_boundary(i)).unwrap_or(0);
        self.delete_to(word, window, cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            let text = self.content[self.selection.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selecting = true;
        let to = self.index_at(ev.position);
        if ev.modifiers.shift { self.select_to(to, cx) } else { self.move_to(to, cx) }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
        } else if self.selecting {
            self.select_to(self.index_at(ev.position), cx);
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = &self.layout else { return 0 };
        self.valid(layout.index(position - layout.bounds.origin - self.scroll))
    }

    /// Lo último pintado puede ser el texto de ejemplo, u otro anterior a este.
    fn valid(&self, index: usize) -> usize {
        self.content.floor_char_boundary(index)
    }

    /// Quita lo que no se puede escribir en este campo.
    fn accept(&self, text: &str) -> String {
        let mut text: String = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\n' && !self.multiline() || c == '\t' { ' ' } else { c })
            .filter(|&c| c == '\n' || !c.is_control())
            .collect();
        let room = MAX_BYTES.saturating_sub(self.content.len());
        if text.len() > room {
            text.truncate((0..=room).rfind(|&i| text.is_char_boundary(i)).unwrap_or(0));
        }
        text
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range.or(self.marked.clone()).unwrap_or(self.selection.clone());
        let text = self.accept(text);
        let mut content = self.content.to_string();
        content.replace_range(range.clone(), &text);
        self.content = content.into();
        range.start..range.start + text.len()
    }

    fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        let offset = |target: usize| {
            let mut utf16 = 0;
            for (i, c) in self.content.char_indices() {
                if utf16 >= target {
                    return i;
                }
                utf16 += c.len_utf16();
            }
            self.content.len()
        };
        offset(range.start)..offset(range.end)
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        let offset = |i: usize| self.content[..i].encode_utf16().count();
        offset(range.start)..offset(range.end)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8_range(&range);
        actual.replace(self.utf16_range(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.utf16_range(&self.selection), reversed: self.reversed })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = self.utf8_range(&range);
        self.reversed = false;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.utf8_range(&r));
        let new = self.replace(range, text);
        self.selection = new.end..new.end;
        self.reversed = false;
        self.marked = None;
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.utf8_range(&r));
        let new = self.replace(range, text);
        let base = self.utf16_range(&(0..new.start)).end;
        self.selection = match selected {
            Some(s) => {
                let s = self.utf8_range(&(base + s.start..base + s.end));
                s.start.min(new.end)..s.end.min(new.end)
            }
            None => new.end..new.end,
        };
        self.reversed = false;
        self.marked = (!new.is_empty()).then_some(new);
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = self.layout.as_ref()?.position(self.utf8_range(&range).start);
        Some(Bounds::new(bounds.origin + self.scroll + at, size(px(1.), LINE_H)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let index = self.index_at(point);
        Some(self.utf16_range(&(0..index)).end)
    }
}

/// Texto ya colocado: una entrada por línea lógica, que puede ocupar varias filas.
struct Layout {
    lines: Vec<(usize, Pixels, WrappedLine)>,
    len: usize,
    bounds: Bounds<Pixels>,
}

impl Layout {
    fn new(lines: impl IntoIterator<Item = WrappedLine>, bounds: Bounds<Pixels>) -> Self {
        let (mut start, mut top) = (0, px(0.));
        let lines: Vec<_> = lines
            .into_iter()
            .map(|line| {
                let entry = (start, top, line);
                start += entry.2.len() + 1;
                top += LINE_H * (entry.2.wrap_boundaries().len() + 1) as f32;
                entry
            })
            .collect();
        Self { lines, len: start.saturating_sub(1), bounds }
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let line = self.lines.iter().rev().find(|(start, ..)| *start <= index);
        let Some((start, top, line)) = line else { return Point::default() };
        let at = line.position_for_index(index - start, LINE_H).unwrap_or_default();
        point(at.x, at.y + *top)
    }

    fn index(&self, at: Point<Pixels>) -> usize {
        let line = self.lines.iter().rev().find(|(_, top, _)| *top <= at.y);
        let Some((start, top, line)) = line.or(self.lines.first()) else { return 0 };
        let at = point(at.x.max(px(0.)), (at.y - *top).max(px(0.)));
        if at.y >= line.size(LINE_H).height {
            return self.len;
        }
        let (Ok(index) | Err(index)) = line.closest_index_for_position(at, LINE_H);
        start + index
    }

    /// Un rectángulo por fila seleccionada.
    fn selection(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut quads = vec![];
        for (start, top, line) in &self.lines {
            let mut ends: Vec<usize> = line
                .wrap_boundaries()
                .iter()
                .map(|b| line.runs()[b.run_ix].glyphs[b.glyph_ix].index)
                .collect();
            ends.push(line.len());
            let mut row_start = 0;
            for (row, end) in ends.into_iter().enumerate() {
                let from = range.start.max(start + row_start);
                let to = range.end.min(start + end);
                if from < to || (range.start <= start + end && range.end > start + end) {
                    let x = |i: usize| {
                        line.unwrapped_layout.x_for_index(i - start)
                            - line.unwrapped_layout.x_for_index(row_start)
                    };
                    let (left, right) = (x(from.min(start + end)), x(to));
                    // Un salto de línea seleccionado también se ve.
                    let width = (right - left).max(px(4.));
                    let origin = point(left, *top + LINE_H * row as f32);
                    quads.push(Bounds::new(origin, size(width, LINE_H)));
                }
                row_start = end;
            }
        }
        quads
    }
}

struct TextElement(Entity<TextInput>);

struct Prepaint {
    layout: Layout,
    cursor: PaintQuad,
    selection: Vec<PaintQuad>,
    scroll: Point<Pixels>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.0.read(cx);
        if !(input.bare && input.multiline()) {
            style.size.height = (LINE_H * input.rows as f32).into();
            return (window.request_layout(style, [], cx), ());
        }
        let (rows, text) = (input.rows, input.content.clone());
        let font = window.text_style();
        let run = font.to_run(text.len());
        let size_px = font.font_size.to_pixels(window.rem_size());
        let id = window.request_measured_layout(style, move |known, space, window, _| {
            let width = known.width.or(match space.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let runs = std::slice::from_ref(&run);
            let lines = window.text_system().shape_text(text.clone(), size_px, runs, width, None);
            let lines = lines.unwrap_or_default();
            let used: usize = lines.iter().map(|line| line.wrap_boundaries().len() + 1).sum();
            size(width.unwrap_or_default(), LINE_H * used.clamp(1, rows) as f32)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let input = self.0.read(cx);
        let style = window.text_style();
        let empty = input.content.is_empty();
        let text = if empty { input.placeholder.clone() } else { input.content.clone() };
        let run = |len, marked: bool| TextRun {
            len,
            font: style.font(),
            color: if empty { COLOR_SYNTAX_COMMENT.into() } else { style.color },
            background_color: None,
            underline: marked.then_some(UnderlineStyle {
                color: Some(style.color),
                thickness: px(1.),
                wavy: false,
            }),
            strikethrough: None,
        };
        let runs = match &input.marked {
            Some(m) if !empty => vec![
                run(m.start, false),
                run(m.end - m.start, true),
                run(text.len() - m.end, false),
            ],
            _ => vec![run(text.len(), false)],
        };
        let size_px = style.font_size.to_pixels(window.rem_size());
        let wrap = input.multiline().then_some(bounds.size.width);
        let lines =
            window.text_system().shape_text(text, size_px, &runs, wrap, None).unwrap_or_default();
        let layout = Layout::new(lines, bounds);

        // Desplaza lo justo para que el cursor quede a la vista.
        let at = if empty { Point::default() } else { layout.position(input.cursor()) };
        let keep = |scroll: Pixels, at: Pixels, extent: Pixels, view: Pixels| {
            if at + scroll < px(0.) {
                -at
            } else if at + extent + scroll > view {
                view - at - extent
            } else {
                scroll
            }
        };
        let scroll = point(
            keep(input.scroll.x, at.x, px(2.), bounds.size.width),
            keep(input.scroll.y, at.y, LINE_H, bounds.size.height),
        );
        let origin = bounds.origin + scroll;
        let cursor = fill(Bounds::new(origin + at, size(px(1.5), LINE_H)), COLOR_ACCENT_CERENKOV);
        let selection = if empty || input.selection.is_empty() {
            vec![]
        } else {
            let quad = |b: Bounds<Pixels>| {
                fill(Bounds::new(origin + b.origin, b.size), fade(COLOR_ACCENT_CERENKOV, 0.3))
            };
            layout.selection(&input.selection).into_iter().map(quad).collect()
        };
        Prepaint { layout, cursor, selection, scroll }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        for quad in prepaint.selection.drain(..) {
            window.paint_quad(quad);
        }
        let origin = bounds.origin + prepaint.scroll;
        for (_, top, line) in &prepaint.layout.lines {
            let at = point(origin.x, origin.y + *top);
            let _ = line.paint(at, LINE_H, TextAlign::Left, None, window, cx);
        }
        if focus.is_focused(window) {
            window.paint_quad(prepaint.cursor.clone());
        }
        let layout = std::mem::replace(&mut prepaint.layout, Layout::new([], bounds));
        self.0.update(cx, |input, _| {
            input.layout = Some(layout);
            input.scroll = prepaint.scroll;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        div()
            .key_context(if self.multiline() { "TextInput TextArea" } else { "TextInput" })
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(|this, _: &Backspace, window, cx| {
                this.delete_to(this.previous(this.cursor()), window, cx)
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                this.delete_to(this.next(this.cursor()), window, cx)
            }))
            .on_action(cx.listener(Self::delete_word))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.vertical(-1., cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.vertical(1., cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.select_to(this.previous(this.cursor()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.select_to(this.next(this.cursor()), cx)
            }))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(|this, _: &Newline, window, cx| {
                this.replace_text_in_range(None, "\n", window, cx)
            }))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .when(!self.bare, |d| {
                d.px_3()
                    .py_2()
                    .rounded(px(RADIUS_PANEL_CONTROL))
                    .border_1()
                    .border_color(if focused {
                        fade(COLOR_ACCENT_CERENKOV, 0.7)
                    } else {
                        COLOR_BORDER_SUBTLE
                    })
                    .bg(COLOR_SURFACE_VOID)
            })
            .text_color(COLOR_TEXT_PRIMARY)
            .child(div().overflow_hidden().child(TextElement(cx.entity())))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
