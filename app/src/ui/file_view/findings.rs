use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    Action, AnyElement, App, Background, Bounds, Context, Div, Entity, Focusable, FontWeight, Half,
    Path as Shape, PathBuilder, Pixels, Point, Rgba, ShapedLine, Task, TextAlign, TextRun,
    TransformationMatrix, Window, anchored, deferred, div, fill, font, linear_color_stop,
    linear_gradient, point, prelude::*, px, size,
};
use stardust_texts::t;

use super::{Doc, FileView, PAD, Saved, gutter};
use crate::{
    files::Root,
    page::Page,
    review::{Finding, Level, Review},
    rules::NewDismissal,
    text::clean,
    theme::*,
    ui::{input::TextInput, widgets::*},
};

const SIGN: Pixels = px(15.);
const GRAINS: usize = 5;
const GRAIN_GAP: Pixels = px(4.);
const PATH_CHARS: usize = 1000;
const STAR: f32 = 4.5;
const UNDER: Pixels = px(2.);
const THICK: Pixels = px(1.1);
const CARD_W: f32 = 460.;
const CARD_H: f32 = 600.;
const EDGE: Pixels = px(12.);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct AskAgent {
    pub root: Root,
    pub text: String,
}

pub struct Told {
    doc: usize,
    line: Option<usize>,
}

pub(super) struct Dismissing {
    id: String,
    path: PathBuf,
    reason: Entity<TextInput>,
    step: Step,
}

enum Step {
    Asking,
    Sending(#[expect(dead_code)] Task<()>),
    Failed(String),
    Done,
}

impl Dismissing {
    fn is(&self, finding: &Finding) -> bool {
        finding.id.as_ref() == Some(&self.id) && finding.path == self.path
    }

    fn can(&self, cx: &App) -> bool {
        let written = !self.reason.read(cx).text().trim().is_empty();
        written && matches!(self.step, Step::Asking | Step::Failed(_))
    }
}

pub fn color_of(level: Level) -> Rgba {
    match level {
        Level::High => COLOR_SEMANTIC_FAULT,
        Level::Medium => COLOR_SEMANTIC_CHECKPOINT,
        Level::Low => COLOR_ACCENT_CERENKOV,
    }
}

pub fn sign_of(level: Level) -> &'static str {
    match level {
        Level::High => "finding-high",
        Level::Medium => "finding-medium",
        Level::Low => "finding-low",
    }
}

fn large_sign_of(level: Level) -> &'static str {
    match level {
        Level::High => "finding-high-large",
        Level::Medium => "finding-medium-large",
        Level::Low => "finding-low-large",
    }
}

fn label_of(level: Level) -> &'static str {
    match level {
        Level::High => t!(findings.high),
        Level::Medium => t!(findings.medium),
        Level::Low => t!(findings.low),
    }
}

fn name_of(finding: &Finding) -> &str {
    finding.name.as_deref().unwrap_or(label_of(finding.level))
}

pub fn summary_of<'a>(findings: impl Iterator<Item = &'a Finding>) -> String {
    let names: BTreeSet<_> =
        findings.map(|finding| (std::cmp::Reverse(finding.level), name_of(finding))).collect();
    names.into_iter().map(|(_, name)| name).collect::<Vec<_>>().join(", ")
}

pub(super) struct Mark {
    level: Level,
    name: String,
    columns: Option<(usize, Option<usize>)>,
    more: usize,
}

pub(super) struct Flag {
    line: usize,
    color: Rgba,
    under: Option<Stroke>,
    sign: Option<(Bounds<Pixels>, &'static str)>,
    name: Option<(Bounds<Pixels>, ShapedLine)>,
}

struct Stroke {
    from: Point<Pixels>,
    to: Pixels,
    starts: bool,
    ends: bool,
}

impl Mark {
    pub(super) fn glow(&self) -> Background {
        let color = color_of(self.level);
        let stop = |alpha, at| linear_color_stop(fade(color, alpha), at);
        linear_gradient(90., stop(0.22, 0.), stop(0.05, 1.))
    }

    pub(super) fn part(&self, page: &Page, line: usize) -> Range<usize> {
        let whole = page.line(line);
        let part = match self.columns {
            Some((from, to)) => page.fragment(line, from - 1, to.map(|to| to - 1)),
            None => whole.clone(),
        };
        let text = &page.text[part.clone()];
        let start = part.start + (text.len() - text.trim_start().len());
        start..start.max(part.start + text.trim_end().len())
    }

    pub(super) fn flag(
        &self,
        line: usize,
        part: Option<(Range<Pixels>, bool, bool)>,
        first: bool,
        end: Pixels,
        row: Bounds<Pixels>,
        window: &Window,
    ) -> Flag {
        let color = color_of(self.level);
        let under = part.map(|(across, starts, ends)| Stroke {
            from: point(across.start, row.bottom() - UNDER),
            to: across.end,
            starts,
            ends,
        });
        let spot = point(row.left() + px(2.), row.top() + (ROW - SIGN).half());
        let sign = first.then(|| (Bounds::new(spot, size(SIGN, SIGN)), sign_of(self.level)));
        let name = first.then(|| self.label(color, window)).and_then(|name| {
            let left = row.right() - EDGE - name.width;
            let place = Bounds::new(point(left, row.top()), size(name.width, ROW));
            (left > end + PAD).then_some((place, name))
        });
        Flag { line, color, under, sign, name }
    }

    fn label(&self, color: Rgba, window: &Window) -> ShapedLine {
        let text = match self.more {
            0 => self.name.clone(),
            more => format!("{} +{more}", self.name),
        };
        let mut font = font(sans());
        font.weight = FontWeight::MEDIUM;
        let run = TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(text.into(), SMALL, &[run], None)
    }
}

impl Flag {
    pub(super) fn tags(&self) -> impl Iterator<Item = (Bounds<Pixels>, usize)> {
        let sign = self.sign.iter().map(|(place, _)| *place);
        sign.chain(self.name.iter().map(|(place, _)| *place)).map(|place| (place, self.line))
    }

    pub(super) fn paint(&self, window: &mut Window, cx: &mut App) {
        if let Some(under) = &self.under {
            under.paint(self.color, window);
        }
        if let Some((place, sign)) = &self.sign {
            let (still, color) = (TransformationMatrix::unit(), self.color.into());
            let _ = window.paint_svg(*place, (*sign).into(), None, still, color, cx);
        }
        if let Some((place, name)) = &self.name {
            let _ = name.paint(place.origin, ROW, TextAlign::Left, None, window, cx);
        }
    }
}

impl Stroke {
    fn paint(&self, color: Rgba, window: &mut Window) {
        let (mut left, y) = (self.from.x, self.from.y);
        let room = (self.to - left).max(px(0.));
        let wide = px(2. * STAR);
        let end = if self.ends && room > wide { self.to - wide - px(1.) } else { self.to };
        let dust = GRAIN_GAP * GRAINS as f32;
        if self.starts && room > dust * 2. {
            for grain in 0..GRAINS {
                let wide = px(0.9 + 0.2 * grain as f32);
                let at = point(left + GRAIN_GAP * grain as f32, y - wide.half());
                let grain = fill(Bounds::new(at, size(wide, wide)), color);
                window.paint_quad(grain.corner_radii(wide.half()));
            }
            left += dust;
        }
        let thin = if self.starts { THICK.half() } else { THICK };
        if let Some(stroke) = tapered(point(left, y), end.max(left), thin, THICK) {
            window.paint_path(stroke, color);
        }
        if self.ends
            && let Some(star) = star(point((self.to - px(STAR)).max(self.from.x), y))
        {
            window.paint_path(star, color);
        }
    }
}

fn tapered(from: Point<Pixels>, to: Pixels, thin: Pixels, thick: Pixels) -> Option<Shape> {
    let mut path = PathBuilder::fill();
    path.move_to(point(from.x, from.y - thin));
    path.line_to(point(to, from.y - thick));
    path.line_to(point(to, from.y + thick));
    path.line_to(point(from.x, from.y + thin));
    path.close();
    path.build().ok()
}

fn star(center: Point<Pixels>) -> Option<Shape> {
    let at = |x: f32, y: f32| center + point(px(x * STAR), px(y * STAR));
    let near = 0.2;
    let mut path = PathBuilder::fill();
    path.move_to(at(0., -1.));
    path.curve_to(at(1., 0.), at(near, -near));
    path.curve_to(at(0., 1.), at(near, near));
    path.curve_to(at(-1., 0.), at(-near, near));
    path.curve_to(at(0., -1.), at(-near, -near));
    path.close();
    path.build().ok()
}

impl FileView {
    pub fn reviewed(&mut self, review: Option<(Root, Arc<Review>)>, cx: &mut Context<Self>) {
        if self.review != review {
            self.review = review;
            if !self.is_dismissing() {
                self.told = None;
            }
            cx.notify();
        }
    }

    fn is_dismissing(&self) -> bool {
        let (Some(asked), Some(told), Some(doc)) = (&self.dismissing, &self.told, self.doc())
        else {
            return false;
        };
        told.doc == doc.id && self.found_at(doc, told.line).into_iter().any(|one| asked.is(one))
    }

    fn close_told(&mut self, cx: &mut Context<Self>) {
        self.told = None;
        self.dismissing.take_if(|asked| matches!(asked.step, Step::Done));
        cx.notify();
    }

    fn start_dismissing(
        &mut self,
        id: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dismissing.as_ref().is_some_and(|asked| matches!(asked.step, Step::Sending(_))) {
            return;
        }
        let reason = cx.new(|cx| TextInput::new(|| t!(findings.reason), 3, cx));
        cx.observe(&reason, |_, _, cx| cx.notify()).detach();
        window.focus(&reason.focus_handle(cx), cx);
        self.dismissing = Some(Dismissing { id, path, reason, step: Step::Asking });
        cx.notify();
    }

    fn send_dismissal(&mut self, cx: &mut Context<Self>) {
        let Some((root, review)) = &self.review else { return };
        let Some(asked) = self.dismissing.as_mut().filter(|asked| asked.can(cx)) else { return };
        let new = NewDismissal {
            id: asked.id.clone(),
            path: asked.path.clone(),
            reason: asked.reason.read(cx).text().trim().to_owned(),
            base: review.base.clone(),
        };
        let root = root.clone();
        let done = cx.background_spawn(async move { new.write(root.path()) });
        asked.step = Step::Sending(cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                let Some(asked) = &mut this.dismissing else { return };
                asked.step = match done {
                    Ok(()) => Step::Done,
                    Err(snag) => Step::Failed(snag.to_string()),
                };
                if matches!(asked.step, Step::Done) {
                    cx.emit(Saved);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn form(&self, asked: &Dismissing, cx: &mut Context<Self>) -> Div {
        let form = div().flex().flex_col().gap_2();
        let busy = match &asked.step {
            Step::Done => return form.child(muted().child(t!(findings.dismissed))),
            step => matches!(step, Step::Sending(_)),
        };
        let failed = match &asked.step {
            Step::Failed(reason) => Some(fault(reason)),
            _ => None,
        };
        let label = if busy { t!(findings.dismissing) } else { t!(findings.dismiss) };
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        form.child(asked.reason.clone())
            .child(muted().text_size(SMALL).child(t!(findings.reason_note)))
            .children(failed)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("keep-finding", t!(common.cancel), Look::Ghost, !busy).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.dismissing = None;
                                cx.notify();
                            }
                        }),
                    ))
                    .child(
                        button("send-dismissal", label, look, asked.can(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.send_dismissal(cx))),
                    ),
            )
    }

    fn found<'a>(&'a self, doc: &'a Doc) -> impl Iterator<Item = &'a Finding> {
        let review = self.review.as_ref().filter(|(root, _)| *root == doc.root);
        review.into_iter().flat_map(|(_, review)| review.of(&doc.path))
    }

    fn found_at<'a>(&'a self, doc: &'a Doc, line: Option<usize>) -> Vec<&'a Finding> {
        let here = |finding: &&Finding| finding.line.map(|line| line - 1) == line;
        let mut found: Vec<_> = self.found(doc).filter(here).collect();
        found.sort_by_key(|finding| std::cmp::Reverse(finding.level));
        found
    }

    pub(super) fn flagged(&self) -> HashMap<usize, Mark> {
        let Some(doc) = self.doc().filter(|doc| !doc.sheet.dirty()) else { return HashMap::new() };
        let lines: BTreeSet<_> = self.found(doc).filter_map(|finding| finding.line).collect();
        let marks = lines.into_iter().filter_map(|line| {
            let found = self.found_at(doc, Some(line - 1));
            let first = found.first()?;
            let mark = Mark {
                level: first.level,
                name: name_of(first).to_owned(),
                columns: first.columns,
                more: found.len() - 1,
            };
            Some((line - 1, mark))
        });
        marks.collect()
    }

    pub(super) fn tagged(&self, at: Point<Pixels>) -> Option<usize> {
        self.tags.iter().find(|(place, _)| place.contains(&at)).map(|(_, line)| *line)
    }

    pub(super) fn tell(&mut self, line: Option<usize>, cx: &mut Context<Self>) {
        let Some(doc) = self.doc().map(|doc| doc.id) else { return };
        let again = self.told.take().is_some_and(|told| told.doc == doc && told.line == line);
        self.told = (!again).then_some(Told { doc, line });
        cx.notify();
    }

    fn below(&self, doc: &Doc, line: usize, window: &Window) -> Option<Point<Pixels>> {
        let (page, rows) = doc.sheet.page.as_ref().filter(|(page, _)| line < page.len())?;
        let row = rows.row_of(page.line(line).end) as f64 + 1. - doc.sheet.top;
        let y = self.bounds.top() + px((row * ROW.to_f64()) as f32);
        let seen = y > self.bounds.top() && y <= self.bounds.bottom() + ROW;
        seen.then(|| point(self.bounds.left() + gutter(page, window), y + px(4.)))
    }

    pub(super) fn whole_file(
        &self,
        doc: &Doc,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let found = self.found_at(doc, None);
        let first = found.first()?;
        let (level, names) = (first.level, summary_of(found.iter().copied()));
        let color = color_of(level);
        Some(
            div()
                .id("whole-file")
                .flex_none()
                .mx_3()
                .mb_2()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(RADIUS_BADGE))
                .bg(fade(color, 0.12))
                .text_size(SMALL)
                .cursor_pointer()
                .hover(|s| s.bg(fade(color, 0.2)))
                .on_click(cx.listener(|this, _, _, cx| this.tell(None, cx)))
                .child(glyph(sign_of(level), 15., color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(color)
                        .font_weight(FontWeight::MEDIUM)
                        .child(names),
                )
                .child(muted().flex_none().child(t!(findings.whole_file))),
        )
    }

    pub(super) fn told(
        &self,
        doc: &Doc,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let told = self.told.as_ref().filter(|told| told.doc == doc.id)?;
        if told.line.is_some() && doc.sheet.dirty() {
            return None;
        }
        let found = self.found_at(doc, told.line);
        if found.is_empty() {
            return None;
        }
        let all = found.iter().enumerate().map(|(ix, finding)| self.about(ix, finding, doc, cx));
        let card = floating().id("told").occlude().p_3().flex().flex_col().gap_3().children(all);
        let Some(line) = told.line else {
            return Some(card.flex_none().mx_3().mb_2().into_any_element());
        };
        let card = card
            .w(px(CARD_W))
            .max_h(px(CARD_H).min(window.viewport_size().height - EDGE * 2.))
            .overflow_y_scroll()
            .on_mouse_down_out(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                if this.tagged(ev.position).is_none() {
                    this.close_told(cx);
                }
            }))
            .child(muted().text_size(SMALL).child("Stardome"));
        let place =
            anchored().position(self.below(doc, line, window)?).snap_to_window_with_margin(EDGE);
        Some(deferred(place.child(card)).into_any_element())
    }

    fn about(&self, ix: usize, finding: &Finding, doc: &Doc, cx: &mut Context<Self>) -> Div {
        let asked = self.dismissing.as_ref().filter(|asked| asked.is(finding));
        let form = asked.map(|asked| self.form(asked, cx));
        let dismiss = finding.id.clone().filter(|_| form.is_none()).map(|id| {
            let path = finding.path.clone();
            button(("dismiss", ix), t!(findings.dismiss), Look::Ghost, true).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.start_dismissing(id.clone(), path.clone(), window, cx)
                },
            ))
        });
        let color = color_of(finding.level);
        let level = label_of(finding.level);
        let level = match finding.blocks {
            true => t!(findings.blocking, level = level),
            false => level.to_owned(),
        };
        let ask = AskAgent { root: doc.root.clone(), text: request(finding, &doc.path) };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(glyph(large_sign_of(finding.level), 26., color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name_of(finding).to_owned()),
                    )
                    .child(badge(level, color).text_size(SMALL)),
            )
            .child(div().child(finding.text.clone()))
            .child(muted().child(finding.fix.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(("ask-agent", ix), t!(findings.ask), Look::Soft, true).on_click(
                        move |_, window, cx| window.dispatch_action(Box::new(ask.clone()), cx),
                    ))
                    .children(dismiss),
            )
            .children(form)
    }
}

fn request(finding: &Finding, path: &Path) -> String {
    let path = clean(&path.display().to_string(), PATH_CHARS);
    let place = finding.line.map_or(path.clone(), |line| format!("{path}:{line}"));
    t!(findings.request, place = place, text = finding.text, fix = finding.fix)
}
