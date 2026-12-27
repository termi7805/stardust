use std::time::Duration;

use alacritty_terminal::{grid::Scroll, term::TermMode};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollEvent, Subscription, Task, UTF16Selection, Window, actions,
    div, prelude::*,
};
use stardust_system::shell::Launch;
use stardust_texts::t;

use super::grid::{Grid, Layout};
use crate::{
    terminal::{
        Shell, Size,
        keys::{self, Touch},
        screen::Screen,
    },
    text::{LINE_CHARS, clean},
    theme::*,
    ui::{
        context_menu::{Choice, Closed, ContextMenu, OpenMenu},
        input::{Copy, Paste, SelectAll},
        shortcuts::shortcut_in,
        widgets::*,
    },
};

actions!(terminal, [New, Close, Next, Previous]);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = terminal, no_json)]
pub struct ScrollBy(pub bool);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = terminal, no_json)]
pub struct ScrollTo(pub bool);

const FRAME: Duration = Duration::from_millis(16);
const FIRST: Size = Size { rows: 14, columns: 100, cell: (8, 17) };
const NOTCH: f32 = 3.;

pub enum Told {
    Ended(Option<i32>),
    Paste(Vec<u8>, usize),
}

pub struct TerminalView {
    shell: Result<Shell, String>,
    focus: FocusHandle,
    pub layout: Option<Layout>,
    marked: String,
    held: Option<MouseButton>,
    selecting: bool,
    rolled: f32,
    menu: Option<(Entity<ContextMenu>, Subscription)>,
    _follow: Task<()>,
}

impl EventEmitter<Told> for TerminalView {}

impl TerminalView {
    pub fn new(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, |this, _, cx| this.noticed(true, cx)).detach();
        cx.on_blur(&focus, window, |this, _, cx| this.noticed(false, cx)).detach();
        let (shell, follow) = match Shell::start(launch, FIRST) {
            Ok((shell, woken)) => {
                let follow = cx.spawn(async move |this, cx| {
                    while woken.recv().await.is_ok() {
                        if this.update(cx, Self::refresh).is_err() {
                            return;
                        }
                        cx.background_executor().timer(FRAME).await;
                    }
                });
                (Ok(shell), follow)
            }
            Err(e) => (Err(clean(&e.to_string(), LINE_CHARS)), Task::ready(())),
        };
        Self {
            shell,
            focus,
            layout: None,
            marked: String::new(),
            held: None,
            selecting: false,
            rolled: 0.,
            menu: None,
            _follow: follow,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Ok(shell) = &self.shell else { return };
        shell.refreshed();
        if let Some(code) = shell.ended() {
            let failed = code.filter(|code| *code != 0 && shell.hasty());
            cx.emit(Told::Ended(failed));
        }
        cx.notify();
    }

    fn noticed(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.marked.clear();
        if let Ok(shell) = &self.shell
            && shell.mode().contains(TermMode::FOCUS_IN_OUT)
        {
            shell.write(if focused { &b"\x1b[I"[..] } else { &b"\x1b[O"[..] });
        }
        cx.notify();
    }

    pub fn end(&mut self) {
        if let Ok(shell) = &mut self.shell {
            shell.end();
        }
    }

    pub fn running(&self) -> Vec<String> {
        self.shell.as_ref().map(Shell::running).unwrap_or_default()
    }

    pub fn screen(&self) -> Option<Screen> {
        self.shell.as_ref().ok().map(Shell::screen)
    }

    pub fn marked(&self) -> &str {
        &self.marked
    }

    pub fn fit(&self, size: Size) {
        if let Ok(shell) = &self.shell {
            shell.resize(size);
        }
    }

    pub fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Ok(shell) = &self.shell {
            shell.typed(bytes);
            cx.notify();
        }
    }

    fn pressed(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.marked.is_empty() {
            return;
        }
        let Ok(shell) = &self.shell else { return };
        let is_mac = cx.platform_info().is_mac();
        if let Some(bytes) = keys::encode(&ev.keystroke, shell.mode(), is_mac) {
            self.send(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.shell.as_ref().ok().and_then(Shell::selected) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let Ok(shell) = &self.shell else { return };
        let keys::Paste { bytes, lines, risky } = keys::paste(text, shell.mode());
        match risky {
            true => cx.emit(Told::Paste(bytes, lines)),
            false => self.send(bytes, cx),
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let Ok(shell) = &self.shell {
            shell.select_all();
            cx.notify();
        }
    }

    fn scroll(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        if let Ok(shell) = &self.shell {
            shell.scroll(scroll);
            cx.notify();
        }
    }

    fn tell(&mut self, what: Touch, at: Point<Pixels>, held: Modifiers) -> bool {
        let (Ok(shell), Some(layout)) = (&self.shell, &self.layout) else { return false };
        if held.shift {
            return false;
        }
        let (row, column, _) = layout.cell_at(at);
        let mode = shell.mode();
        if let Some(bytes) = keys::touch(what, (row, column), held, mode) {
            shell.write(bytes);
        }
        mode.intersects(TermMode::MOUSE_MODE)
    }

    fn down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.tell(Touch::Down(ev.button), ev.position, ev.modifiers) {
            self.held = Some(ev.button);
            return;
        }
        match ev.button {
            MouseButton::Left => {}
            MouseButton::Right => return self.show_menu(ev.position, window, cx),
            _ => return,
        }
        let (Ok(shell), Some(layout)) = (&self.shell, &self.layout) else { return };
        let (row, column, right) = layout.cell_at(ev.position);
        shell.press(row, column, right, ev.click_count, ev.modifiers.shift);
        self.selecting = true;
        cx.notify();
    }

    fn moved(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && ev.pressed_button == Some(MouseButton::Left) {
            let (Ok(shell), Some(layout)) = (&self.shell, &self.layout) else { return };
            let beyond = layout.beyond(ev.position);
            if beyond != 0 {
                shell.scroll(Scroll::Delta(beyond));
            }
            let (row, column, right) = layout.cell_at(ev.position);
            shell.stretch(row, column, right);
            return cx.notify();
        }
        self.selecting = false;
        self.tell(Touch::Drag(ev.pressed_button), ev.position, ev.modifiers);
    }

    fn up(&mut self, ev: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
        if self.held.take_if(|held| *held == ev.button).is_some() {
            self.tell(Touch::Up(ev.button), ev.position, ev.modifiers);
        }
    }

    fn wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Ok(shell), Some(layout)) = (&self.shell, &self.layout) else { return };
        let height = layout.cell.height;
        let delta = match ev.delta {
            gpui::ScrollDelta::Lines(lines) => lines.y * NOTCH,
            gpui::ScrollDelta::Pixels(pixels) => pixels.y / height,
        };
        if delta * self.rolled < 0. {
            self.rolled = 0.;
        }
        self.rolled += delta;
        let lines = self.rolled.trunc() as i32;
        self.rolled -= lines as f32;
        if lines == 0 {
            return;
        }
        let mode = shell.mode();
        let turns = lines.unsigned_abs().min(20) as usize;
        let up = lines > 0;
        if mode.intersects(TermMode::MOUSE_MODE) && !ev.modifiers.shift {
            for _ in 0..turns {
                self.tell(Touch::Wheel { up }, ev.position, ev.modifiers);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow = match (mode.contains(TermMode::APP_CURSOR), up) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1bOB",
                (false, true) => "\x1b[A",
                (false, false) => "\x1b[B",
            };
            shell.write(arrow.repeat(turns).into_bytes());
        } else {
            self.scroll(Scroll::Delta(lines), cx);
        }
        cx.stop_propagation();
    }

    fn show_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.shell.as_ref().ok().and_then(Shell::selected).is_some();
        let choice = |icon, label, action: Box<dyn gpui::Action>| {
            let keys = shortcut_in("Terminal", &*action, cx);
            let this = cx.weak_entity();
            Choice::new(icon, label, move |window, cx| {
                if let Some(this) = this.upgrade() {
                    window.focus(&this.focus_handle(cx), cx);
                }
                window.dispatch_action(action, cx);
            })
            .keys(keys)
        };
        let edit = vec![
            choice("copy", t!(terminal.copy), Box::new(Copy)).enabled(selected),
            choice("paste", t!(terminal.paste), Box::new(Paste)),
            choice("terminal", t!(terminal.select_all), Box::new(SelectAll)),
        ];
        let own = vec![
            choice("plus", t!(terminal.new), Box::new(New)),
            choice("close", t!(terminal.close), Box::new(Close)),
        ];
        let menu = ContextMenu::open(at, vec![edit, own], window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked.clear();
        self.send(keys::text(text), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = text.chars().filter(|c| !c.is_control()).collect();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (layout, cursor) = (self.layout.as_ref()?, self.screen()?.cursor?);
        Some(Bounds::new(layout.corner(cursor.row, cursor.column), layout.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().key_context("Terminal").track_focus(&self.focus).size_full();
        if let Err(e) = &self.shell {
            let text = t!(terminal.failed, error = e);
            return base.child(placeholder(text)).into_any_element();
        }
        let any = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];
        let base = any.into_iter().fold(base, |base, button| {
            base.on_mouse_down(button, cx.listener(Self::down))
                .on_mouse_up(button, cx.listener(Self::up))
                .on_mouse_up_out(button, cx.listener(Self::up))
        });
        base.cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::pressed))
            .on_mouse_move(cx.listener(Self::moved))
            .on_scroll(cx.listener(Self::wheel))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|this, by: &ScrollBy, _, cx| {
                this.scroll(if by.0 { Scroll::PageUp } else { Scroll::PageDown }, cx);
            }))
            .on_action(cx.listener(|this, to: &ScrollTo, _, cx| {
                this.scroll(if to.0 { Scroll::Top } else { Scroll::Bottom }, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| {
                let at = this.layout.as_ref().map(|layout| layout.corner(0, 2));
                this.show_menu(at.unwrap_or_default(), window, cx);
            }))
            .px_4()
            .pb_2()
            .font_family(mono())
            .text_size(code_text())
            .child(Grid(cx.entity()))
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
            .into_any_element()
    }
}
