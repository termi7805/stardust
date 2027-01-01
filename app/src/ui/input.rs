use std::ops::Range;

use gpui::{
    Action, App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad, Pixels,
    Point, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, relative, size,
};

use super::select::line_quads;
use crate::{
    attach::has_files,
    page::Page,
    sheet::{Motion, Sheet},
    theme::*,
};

actions!(
    text_input,
    [Backspace, Delete, DeleteWord, SelectAll, Newline, Paste, PasteText, Cut, Copy, Undo, Redo,]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = text_input, no_json)]
pub struct Move(pub Motion, pub bool);

const MAX_BYTES: usize = 64 * 1024;

pub type Hint = fn() -> &'static str;

pub struct Changed;

pub struct Typed;

pub struct PastedFiles(pub ClipboardItem);

pub struct TextInput {
    focus: FocusHandle,
    content: SharedString,
    placeholder: Hint,
    rows: usize,
    sheet: Sheet,
    column: Option<Pixels>,
    layout: Option<Layout>,
    scroll: Point<Pixels>,
    selecting: bool,
    bare: bool,
    takes_files: bool,
    secret: bool,
}

impl EventEmitter<Changed> for TextInput {}
impl EventEmitter<Typed> for TextInput {}
impl EventEmitter<PastedFiles> for TextInput {}

impl TextInput {
    pub fn new(placeholder: Hint, rows: usize, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            placeholder,
            rows,
            sheet: Sheet::of(String::new()),
            column: None,
            layout: None,
            scroll: Point::default(),
            selecting: false,
            bare: false,
            takes_files: false,
            secret: false,
        }
    }

    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    pub fn with_files(mut self) -> Self {
        self.takes_files = true;
        self
    }

    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    pub fn turn_into(&mut self, placeholder: Hint, takes_files: bool) {
        (self.placeholder, self.takes_files) = (placeholder, takes_files);
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn at_end(&self) -> bool {
        self.sheet.selected() == (self.content.len()..self.content.len())
    }

    pub fn before_cursor(&self) -> &str {
        &self.content[..self.cursor()]
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.sheet = Sheet::of(self.content.to_string());
        self.changed(cx);
    }

    pub fn rewrite(&mut self, text: &str, cx: &mut Context<Self>) {
        self.put_apart(0..self.content.len(), text, cx);
    }

    pub fn add_paragraph(&mut self, text: &str, cx: &mut Context<Self>) {
        let written = self.content.trim_end().len();
        let gap = if written == 0 { "" } else { "\n\n" };
        self.put_apart(written..self.content.len(), &format!("{gap}{text}"), cx);
    }

    pub fn add_word(&mut self, word: &str, cx: &mut Context<Self>) {
        let at = self.sheet.head;
        let (before, after) = self.content.split_at(at);
        let gap = |clear: bool| if clear { "" } else { " " };
        let lead = gap(before.is_empty() || before.ends_with(char::is_whitespace));
        let trail = gap(after.starts_with(char::is_whitespace));
        let text = self.accept(&format!("{lead}{word}{trail}"));
        self.put_apart(at..at, &text, cx);
    }

    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.sheet.move_to(range.start, false);
        self.sheet.move_to(range.end, true);
        self.column = None;
        cx.notify();
    }

    fn put_apart(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.sheet.seal();
        self.sheet.write(range, text);
        self.sheet.seal();
        self.edited(cx);
    }

    fn write(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let text = self.accept(text);
        self.sheet.write(range, &text);
        cx.emit(Typed);
        self.edited(cx);
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        if self.secret {
            self.sheet.forget();
        }
        if let Some((page, _)) = &self.sheet.page {
            self.content = page.text.clone().into();
        }
        self.column = None;
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn turn(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.sheet.turn(back).is_some() {
            cx.emit(Typed);
            self.edited(cx);
        }
    }

    fn multiline(&self) -> bool {
        self.rows > 1
    }

    fn cursor(&self) -> usize {
        self.sheet.head
    }

    fn travel(&mut self, Move(motion, extend): &Move, _: &mut Window, cx: &mut Context<Self>) {
        match motion {
            Motion::Up => self.vertical(-1., *extend),
            Motion::Down => self.vertical(1., *extend),
            _ => {
                self.sheet.travel(*motion, *extend, 1);
                self.column = None;
            }
        }
        cx.notify();
    }

    fn vertical(&mut self, rows: f32, extend: bool) {
        let Some(layout) = &self.layout else { return };
        let mut at = layout.position(self.cursor());
        at.x = self.column.unwrap_or(at.x);
        at.y += line_height() * (rows + 0.5);
        let to = if at.y < px(0.) { 0 } else { self.valid(layout.index(at)) };
        self.sheet.move_to(to, extend);
        self.column = Some(at.x);
    }

    pub fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select(0..self.content.len(), cx);
    }

    fn erase(&mut self, to: fn(&Page, usize) -> usize, cx: &mut Context<Self>) {
        if let Some(range) = self.sheet.erasing(to) {
            self.write(range, "", cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        match self.sheet.copied() {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.sheet.selected();
        if !selected.is_empty() {
            self.copy(&Copy, window, cx);
            self.write(selected, "", cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().filter(|item| self.takes_files && has_files(item)) {
            Some(item) => cx.emit(PastedFiles(item)),
            None => self.paste_text(&PasteText, window, cx),
        }
    }

    fn paste_text(&mut self, _: &PasteText, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.sheet.seal();
            self.write(self.sheet.selected(), &text, cx);
            self.sheet.seal();
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selecting = ev.click_count == 1;
        let at = match ev.click_count {
            2 => self.letter_at(ev.position),
            _ => self.index_at(ev.position),
        };
        self.sheet.press(at, ev.click_count, ev.modifiers.shift);
        self.column = None;
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
        } else if self.selecting {
            let to = self.index_at(ev.position);
            if self.sheet.stretch(to) {
                self.column = None;
                cx.notify();
            }
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = &self.layout else { return 0 };
        self.valid(layout.index(position - layout.bounds.origin - self.scroll))
    }

    fn letter_at(&self, position: Point<Pixels>) -> usize {
        let near = self.index_at(position);
        let Some(layout) = &self.layout else { return near };
        let on = layout.letter(position - layout.bounds.origin - self.scroll);
        on.map_or_else(|| last_letter(&self.content, near), |at| self.valid(at))
    }

    fn valid(&self, index: usize) -> usize {
        self.content.floor_char_boundary(index)
    }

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

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        let range = range.map(|range| self.utf8_range(&range));
        range.or(self.sheet.marked.clone()).unwrap_or(self.sheet.selected())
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
        Some(UTF16Selection {
            range: self.utf16_range(&self.sheet.selected()),
            reversed: self.sheet.head < self.sheet.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.utf8_range(&range);
        self.select(range, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.sheet.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.sheet.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        self.write(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        let text = self.accept(text);
        self.sheet.compose(range, &text, selected);
        cx.emit(Typed);
        self.edited(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = self.layout.as_ref()?.position(self.utf8_range(&range).start);
        Some(Bounds::new(bounds.origin + self.scroll + at, size(px(1.), line_height())))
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

fn last_letter(text: &str, at: usize) -> usize {
    let line = &text[text[..at].rfind('\n').map_or(0, |start| start + 1)..at];
    let ends = text[at..].is_empty() || text[at..].starts_with('\n');
    let last = line.chars().next_back().filter(|_| ends);
    at - last.map_or(0, char::len_utf8)
}

fn line_height() -> Pixels {
    px(LINE_PX)
}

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
                top += line_height() * (entry.2.wrap_boundaries().len() + 1) as f32;
                entry
            })
            .collect();
        Self { lines, len: start.saturating_sub(1), bounds }
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let line = self.lines.iter().rev().find(|(start, ..)| *start <= index);
        let Some((start, top, line)) = line else { return Point::default() };
        let at = line.position_for_index(index - start, line_height()).unwrap_or_default();
        point(at.x, at.y + *top)
    }

    fn index(&self, at: Point<Pixels>) -> usize {
        let line = self.lines.iter().rev().find(|(_, top, _)| *top <= at.y);
        let Some((start, top, line)) = line.or(self.lines.first()) else { return 0 };
        let at = point(at.x.max(px(0.)), (at.y - *top).max(px(0.)));
        if at.y >= line.size(line_height()).height {
            return self.len;
        }
        let (Ok(index) | Err(index)) = line.closest_index_for_position(at, line_height());
        start + index
    }

    fn letter(&self, at: Point<Pixels>) -> Option<usize> {
        let (start, top, line) = self.lines.iter().rev().find(|(_, top, _)| *top <= at.y)?;
        let on = line.index_for_position(point(at.x, at.y - *top), line_height()).ok()?;
        Some(start + on)
    }

    fn selection(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let quads = |(start, top, line): &(usize, Pixels, WrappedLine)| {
            line_quads(line, *start, range, point(px(0.), *top), line_height())
        };
        self.lines.iter().flat_map(quads).collect()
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
            style.size.height = (line_height() * input.rows as f32).into();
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
            let widest = lines.iter().map(|line| line.width()).fold(px(0.), Pixels::max).ceil();
            let natural = if space.width == AvailableSpace::MaxContent { widest } else { px(0.) };
            size(width.unwrap_or(natural), line_height() * used.clamp(1, rows) as f32)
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
        let text = if empty { (input.placeholder)().into() } else { input.content.clone() };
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
        let size_px = style.font_size.to_pixels(window.rem_size());
        let hint = empty && bounds.size.height < line_height() * 2.;
        let text = match hint {
            true => {
                let mut wrapper = window.text_system().line_wrapper(style.font(), size_px);
                let runs = [run(text.len(), false)];
                let from = gpui::TruncateFrom::End;
                wrapper.truncate_line(text, bounds.size.width, "…", &runs, from).0
            }
            false => text,
        };
        let runs = match &input.sheet.marked {
            Some(m) if !empty => vec![
                run(m.start, false),
                run(m.end - m.start, true),
                run(text.len() - m.end, false),
            ],
            _ => vec![run(text.len(), false)],
        };
        let wrap = (input.multiline() && !hint).then_some(bounds.size.width);
        let lines =
            window.text_system().shape_text(text, size_px, &runs, wrap, None).unwrap_or_default();
        let layout = Layout::new(lines, bounds);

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
            keep(input.scroll.y, at.y, line_height(), bounds.size.height),
        );
        let origin = bounds.origin + scroll;
        let cursor =
            fill(Bounds::new(origin + at, size(px(1.5), line_height())), COLOR_ACCENT_CERENKOV);
        let selection = if empty || input.sheet.selected().is_empty() {
            vec![]
        } else {
            let quad = |b: Bounds<Pixels>| {
                fill(Bounds::new(origin + b.origin, b.size), fade(COLOR_ACCENT_CERENKOV, 0.3))
            };
            layout.selection(&input.sheet.selected()).into_iter().map(quad).collect()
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
            let _ = line.paint(at, line_height(), TextAlign::Left, None, window, cx);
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
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.erase(Page::before, cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.erase(Page::after, cx)))
            .on_action(cx.listener(|this, _: &DeleteWord, _, cx| this.erase(Page::word_before, cx)))
            .on_action(cx.listener(Self::travel))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.turn(true, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.turn(false, cx)))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|this, _: &Newline, _, cx| {
                this.write(this.sheet.selected(), "\n", cx);
            }))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::paste_text))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn play(
        secret: bool,
        scene: impl FnOnce(&mut TextInput, &mut Window, &mut Context<TextInput>) + 'static,
    ) {
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let ended = done.clone();
        let screen =
            if cfg!(windows) { gpui_platform::application } else { gpui_platform::headless };
        let app = screen().with_quit_mode(gpui::QuitMode::Explicit);
        app.run(move |cx| {
            let field = move |cx: &mut Context<TextInput>| {
                let input = TextInput::new(|| "", 3, cx);
                if secret { input.secret() } else { input }
            };
            let hidden = gpui::WindowOptions { show: false, focus: false, ..Default::default() };
            let window = cx.open_window(hidden, move |_, cx| cx.new(field));
            cx.spawn(async move |cx| {
                window.await.unwrap().update(cx, scene).unwrap();
                ended.set(true);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        assert!(done.get());
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "AppKit needs the main thread, and tests run on others"
    )]
    fn accents_and_emoji_are_undone_whole() {
        play(false, |input, window, cx| {
            input.replace_text_in_range(None, "😀 ", window, cx);
            for letter in ["c", "a", "f"] {
                input.replace_text_in_range(None, letter, window, cx);
            }
            input.replace_and_mark_text_in_range(None, "´", Some(1..1), window, cx);
            assert_eq!(input.marked_text_range(window, cx), Some(6..7));
            input.replace_text_in_range(None, "é", window, cx);
            assert_eq!((input.text(), input.marked_text_range(window, cx)), ("😀 café", None));
            input.turn(true, cx);
            assert_eq!(input.text(), "😀 ");
            input.erase(Page::before, cx);
            input.erase(Page::before, cx);
            assert_eq!(input.text(), "");
            input.turn(true, cx);
            assert_eq!(input.text(), "😀 ");
        });
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "AppKit needs the main thread, and tests run on others"
    )]
    fn what_the_app_writes_can_be_undone_but_a_new_text_starts_again() {
        play(false, |input, window, cx| {
            input.replace_text_in_range(None, "hola", window, cx);
            input.add_paragraph("arregla\testo", cx);
            assert_eq!(input.text(), "hola\n\narregla\testo");
            input.replace_text_in_range(None, "!", window, cx);
            input.turn(true, cx);
            input.turn(true, cx);
            assert_eq!(input.text(), "hola");
            input.add_word("src", cx);
            assert_eq!(input.text(), "hola src ");
            input.rewrite("/model ", cx);
            input.turn(true, cx);
            input.turn(true, cx);
            assert_eq!(input.text(), "hola");
            input.set_text("", cx);
            input.turn(true, cx);
            assert_eq!(input.text(), "", "lo enviado no vuelve");
            input.turn(false, cx);
            assert_eq!(input.text(), "");
        });
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "AppKit needs the main thread, and tests run on others"
    )]
    fn a_secret_field_remembers_nothing() {
        play(true, |input, window, cx| {
            input.replace_text_in_range(None, "codigo", window, cx);
            input.erase(Page::word_before, cx);
            input.turn(true, cx);
            assert_eq!(input.text(), "");
        });
    }

    #[test]
    fn past_the_end_of_a_line_its_last_letter_counts() {
        let text = "uno añ\ndos\n";
        assert_eq!(last_letter(text, 7), 5);
        assert_eq!(last_letter(text, 11), 10);
        assert_eq!(last_letter(text, 12), 12, "la línea vacía se queda como está");
        assert_eq!(last_letter(text, 2), 2, "dentro de la línea no se mueve");
        assert_eq!(last_letter("", 0), 0);
    }
}
