use std::ops::Range;

use gpui::{Context, Div, Entity, Focusable, Task, Window, div, prelude::*, px};
use stardust_texts::t;

use super::FileView;
use crate::{
    page::split_lines,
    sheet::{Matches, Sheet},
    theme::*,
    ui::{
        input::{Changed, SelectAll, TextInput},
        widgets::*,
    },
};

#[derive(Clone, Copy, PartialEq)]
pub enum Ask {
    Text,
    Line,
}

pub struct Bar {
    pub open: Option<Ask>,
    pub matches: Matches,
    query: Entity<TextInput>,
    line: Entity<TextInput>,
    finding: Option<Task<()>>,
}

impl Bar {
    pub fn new(cx: &mut Context<FileView>) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(viewer.find_hint), 1, cx).bare());
        cx.subscribe(&query, |this, _, _: &Changed, cx| this.find(true, cx)).detach();
        Self {
            open: None,
            matches: Matches::default(),
            query,
            line: cx.new(|cx| TextInput::new(|| t!(viewer.line_hint), 1, cx).bare()),
            finding: None,
        }
    }

    fn input(&self, ask: Ask) -> &Entity<TextInput> {
        if ask == Ask::Text { &self.query } else { &self.line }
    }
}

pub fn row(input: Entity<TextInput>) -> Div {
    div()
        .key_context("FileBar")
        .flex_none()
        .h(px(38.))
        .pl_3()
        .pr_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .bg(COLOR_SURFACE_VOID)
        .child(glyph("search", 15., COLOR_TEXT_MUTED))
        .child(div().flex_1().min_w_0().child(input))
}

pub fn tally(n: usize, at: Option<usize>) -> String {
    match at {
        _ if n == 0 => t!(viewer.none).into(),
        Some(ix) => t!(viewer.match_of, ix = ix + 1, n = n),
        None => t!(viewer.matches, n = n),
    }
}

impl FileView {
    pub(super) fn show_bar(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        self.bar.open = Some(ask);
        let input = self.bar.input(ask).clone();
        window.focus(&input.focus_handle(cx), cx);
        input.update(cx, |input, cx| input.select_all(&SelectAll, window, cx));
        self.find(false, cx);
        cx.notify();
    }

    pub(super) fn hide_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bar.open = None;
        self.find(false, cx);
        window.focus(&self.focus, cx);
    }

    pub(super) fn find(&mut self, jump: bool, cx: &mut Context<Self>) {
        let query = self.bar.query.read(cx).text().to_owned();
        let page = self.sheet().and_then(|sheet| Some(sheet.page.as_ref()?.0.clone()));
        let asked = self.bar.open == Some(Ask::Text) && !query.is_empty();
        let Some(page) = page.filter(|_| asked) else {
            (self.bar.matches, self.bar.finding) = (Matches::default(), None);
            return cx.notify();
        };
        let found = cx.background_spawn(async move { page.find(&query) });
        self.bar.finding = Some(cx.spawn(async move |this, cx| {
            let matches = found.await;
            let _ = this.update(cx, |this, cx| {
                (this.bar.matches, this.bar.finding) = (Matches::new(matches), None);
                if jump {
                    this.jump(0);
                }
                cx.notify();
            });
        }));
    }

    fn chosen(&self) -> Range<usize> {
        self.sheet().map(Sheet::selected).unwrap_or_default()
    }

    fn jump(&mut self, by: isize) {
        if let Some(to) = self.bar.matches.step(by, &self.chosen())
            && let Some(sheet) = self.sheet_mut()
        {
            sheet.show(to);
        }
    }

    pub(super) fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        match self.bar.open {
            Some(Ask::Text) => self.jump(by),
            Some(Ask::Line) => {
                let typed = format!(":{}", self.bar.line.read(cx).text().trim());
                if let (_, Some(lines)) = split_lines(&typed) {
                    if let Some(sheet) = self.sheet_mut() {
                        sheet.go(&lines);
                    }
                    self.hide_bar(window, cx);
                }
            }
            None => self.show_bar(Ask::Text, window, cx),
        }
        cx.notify();
    }

    pub(super) fn asks(&self, cx: &mut Context<Self>) -> Option<Div> {
        let bar = &self.bar;
        let input = bar.input(bar.open?);
        let close = dismiss("close-bar")
            .on_click(cx.listener(|this, _, window, cx| this.hide_bar(window, cx)));
        let row = row(input.clone()).mx_3().mb_2();
        if bar.open == Some(Ask::Line) {
            return Some(row.child(close));
        }
        let (ix, on) = bar.matches.current(&self.chosen());
        let empty = bar.query.read(cx).text().is_empty() || bar.finding.is_some();
        let count = match bar.matches.len() {
            0 if empty => String::new(),
            n => tally(n, on.then_some(ix)),
        };
        let some = !bar.matches.is_empty();
        let go = |id, icon, label, by| {
            icon_button(id, icon, label, Look::Ghost, some)
                .on_click(cx.listener(move |this, _, window, cx| this.step(by, window, cx)))
        };
        Some(
            row.child(muted().flex_none().text_size(SMALL).child(count))
                .child(go("previous", "chevron-up", t!(viewer.previous), -1))
                .child(go("next", "chevron", t!(viewer.next), 1))
                .child(close),
        )
    }
}
