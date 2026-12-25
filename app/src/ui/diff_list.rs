use std::{cell::RefCell, ops::Range, path::PathBuf, rc::Rc};

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, ScrollStrategy, Stateful, StyledText,
    UniformListScrollHandle, Window, div, font, prelude::*, px, uniform_list,
};
use stardust_core::SessionId;
use stardust_texts::t;

use super::{
    Confirm, SelectDown, SelectUp, act,
    explorer::{First, Last, PageDown, PageUp},
    file_view::OpenFile,
    widgets::*,
};
use crate::{
    diff::{DiffText, LineKind, Row},
    files::Root,
    model::{Model, NodeKey},
    text::live,
    theme::*,
};

const GUTTER: f32 = 48.;
const EDGE: f32 = 24.;
const PAGE: isize = 20;

#[derive(Clone, PartialEq)]
pub enum Owner {
    Session(SessionId),
    Phase(NodeKey, String),
    File(PathBuf),
}

pub struct Shown {
    pub owner: Owner,
    pub text: Rc<RefCell<DiffText>>,
    pub truncated: bool,
    pub root: Option<Root>,
}

pub struct DiffList {
    model: Entity<Model>,
    shown: Option<Shown>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    cursor: usize,
}

impl Focusable for DiffList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DiffList {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        Self {
            model,
            shown: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
        }
    }

    pub fn show(&mut self, shown: Shown, width: f32, window: &Window) {
        let font = window.text_system().resolve_font(&font(mono()));
        let char_w = window.text_system().ch_advance(font, SMALL).unwrap_or(px(8.));
        let room = width - GUTTER - EDGE;
        shown.text.borrow_mut().wrap((room / f32::from(char_w)) as usize);
        let old = self.shown.replace(shown);
        let now = self.shown.as_ref();
        if old.as_ref().map(|old| &old.owner) != now.map(|now| &now.owner) {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.cursor = 0;
        } else if let (Some(old), Some(now)) = (old, now)
            && !Rc::ptr_eq(&old.text, &now.text)
        {
            self.cursor = self.cursor.min(now.text.borrow().lines().saturating_sub(1));
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else { return };
        let text = shown.text.borrow();
        let last = text.lines().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
        self.scroll.scroll_to_item(text.row_of(self.cursor), ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else { return };
        let Some(target) = shown.text.borrow().target(line) else { return };
        self.cursor = line;
        cx.notify();
        let name = crate::text::clean(&target.path.to_string_lossy(), 200);
        let root = shown.root.clone().filter(|root| root.path().is_dir());
        let trouble = match root {
            None => live!(changes.folder_gone),
            Some(root) if root.join(&target.path).symlink_metadata().is_ok() => {
                let lines = target.line.map(|line| line..=line);
                let open = OpenFile { root, path: target.path, lines };
                return window.dispatch_action(Box::new(open), cx);
            }
            Some(_) if target.deleted => live!(changes.file_deleted, file = name),
            Some(_) => live!(changes.file_gone, file = name),
        };
        act(&self.model, cx, |m| m.fail(trouble));
    }

    fn row(&self, ix: usize, line: usize, row: Row, on: bool, cx: &mut Context<Self>) -> Line {
        let look = line_look(row.kind);
        paint(ix, row, look)
            .when(on, |d| d.bg(fade(COLOR_ACCENT_CERENKOV, 0.22)))
            .cursor_pointer()
            .when(!on, |d| d.hover(|s| s.bg(fade(COLOR_ACCENT_CERENKOV, 0.12))))
            .on_click(cx.listener(move |this, _, window, cx| this.open(line, window, cx)))
    }
}

type Line = Stateful<gpui::Div>;

fn paint(ix: usize, row: Row, (color, background): (gpui::Rgba, gpui::Rgba)) -> Line {
    div()
        .id(ix)
        .h(ROW)
        .w_full()
        .flex()
        .whitespace_nowrap()
        .text_color(color)
        .bg(background)
        .child(
            div()
                .w(px(GUTTER))
                .flex_none()
                .pr_3()
                .text_right()
                .text_color(COLOR_SYNTAX_COMMENT)
                .children(row.number.map(|n| n.to_string())),
        )
        .child(StyledText::new(row.text.to_owned()).with_highlights(row.styles))
}

fn line_look(kind: LineKind) -> (gpui::Rgba, gpui::Rgba) {
    let none = veil(0.);
    match kind {
        LineKind::File => (COLOR_TEXT_PRIMARY, COLOR_SURFACE_ELEVATED),
        LineKind::Meta => (COLOR_SYNTAX_COMMENT, none),
        LineKind::Warning => (COLOR_SEMANTIC_FAULT, fade(COLOR_SEMANTIC_FAULT, 0.12)),
        LineKind::Hunk => (COLOR_ACCENT_CERENKOV, fade(COLOR_ACCENT_CERENKOV, 0.06)),
        LineKind::Added => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_VERIFIED, 0.13)),
        LineKind::Removed => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_FAULT, 0.15)),
        LineKind::Context => (COLOR_TEXT_MUTED, none),
    }
}

impl Render for DiffList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown.as_ref();
        let rows = shown.map_or(0, |s| s.text.borrow().len() + s.truncated as usize);
        let rows = uniform_list(
            "diff",
            rows,
            cx.processor(|this, range: Range<usize>, window, cx| {
                let Some(shown) = &this.shown else { return vec![] };
                let text = shown.text.clone();
                let text = text.borrow();
                text.look(&range, cx.entity_id(), cx);
                let focused = this.focus.is_focused(window);
                range
                    .map(|ix| match text.line_of(ix) {
                        Some(line) => {
                            this.row(ix, line, text.row(ix), focused && line == this.cursor, cx)
                        }
                        None => {
                            let (kind, text) = (LineKind::Hunk, t!(changes.missing));
                            let row = Row { kind, text, number: None, styles: vec![] };
                            paint(ix, row, line_look(kind))
                        }
                    })
                    .collect()
            }),
        );
        div()
            .id("changes")
            .key_context("DiffList")
            .aria_label(t!(changes.title))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.step(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.step(isize::MAX, cx)))
            .on_action(
                cx.listener(|this, _: &Confirm, window, cx| this.open(this.cursor, window, cx)),
            )
            .size_full()
            .font_family(mono())
            .text_size(SMALL)
            .child(rows.track_scroll(&self.scroll).size_full())
    }
}
