pub mod findings;

use std::{cell::RefCell, ops::Range, path::PathBuf, rc::Rc};

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollStrategy, SharedString, Stateful,
    StyledText, Subscription, TextRun, UniformListScrollHandle, Window, actions, div, font,
    prelude::*, uniform_list,
};
use stardust_core::SessionId;
use stardust_texts::t;

use self::findings::{Dismissed, Found, Laid};
use super::{
    Confirm, Dismiss, OpenInEditor, SelectDown, SelectUp, act,
    composer::Send,
    context_menu::{Choice, Closed, ContextMenu},
    dismissal::Dismissal,
    editor,
    explorer::{First, Last, PageDown, PageUp},
    file_view::{OpenFile, findings::color_of},
    input::TextInput,
    shortcuts::shortcut,
    widgets::*,
};
use crate::{
    comments::{Anchor, Comment, MAX_LINES},
    diff::{DiffText, LineKind, Row},
    editors::Ask,
    files::Root,
    model::{Model, NodeKey},
    scale::Sizes,
    text::{Live, live},
    theme::*,
};

const GUTTER: f32 = 48.;
const EDGE: f32 = 24.;
const PAGE: isize = 20;
const CARD_X: f32 = 12.;
const CARD_PAD: f32 = 12.;
const BODY_ROWS: usize = 12;
const WRITING_ROWS: usize = 8;

actions!(diff_list, [Annotate, ExtendUp, ExtendDown, NextFinding, PreviousFinding]);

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
    pub findings: Option<Found>,
}

struct Writing {
    session: SessionId,
    id: Option<u32>,
    before: String,
    anchor: Anchor,
    lines: Option<Range<usize>>,
    input: Entity<TextInput>,
}

#[derive(Clone)]
enum What {
    Comment(Rc<Comment>),
    Writing,
    Finding(usize),
    More(usize),
}

#[derive(Clone)]
struct Card {
    before: usize,
    rows: usize,
    what: What,
}

#[derive(Debug, PartialEq, Eq)]
enum Spot {
    Row(usize),
    Card { at: usize, part: usize },
}

fn spot(ix: usize, cards: impl Iterator<Item = (usize, usize)>) -> Spot {
    let mut shift = 0;
    for (at, (before, rows)) in cards.enumerate() {
        let start = before + shift;
        if ix < start {
            break;
        }
        if ix < start + rows {
            return Spot::Card { at, part: ix - start };
        }
        shift += rows;
    }
    Spot::Row(ix - shift)
}

pub struct DiffList {
    model: Entity<Model>,
    shown: Option<Shown>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    cursor: usize,
    mark: Option<usize>,
    picking: Option<(usize, usize)>,
    writing: Option<Writing>,
    reveal: bool,
    aim: Option<usize>,
    width: f32,
    row: Pixels,
    placed: Vec<(usize, usize)>,
    held: Option<usize>,
    menu: Option<(Entity<ContextMenu>, Subscription)>,
    laid: Option<Laid>,
    current: Option<usize>,
    going: Option<usize>,
    all_top: bool,
    dismissing: Option<Entity<Dismissal>>,
}

impl EventEmitter<Dismissed> for DiffList {}

impl Focusable for DiffList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DiffList {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Sizes>(|this, _| this.hold()).detach();
        Self {
            model,
            shown: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
            mark: None,
            picking: None,
            writing: None,
            reveal: false,
            aim: None,
            width: 0.,
            row: code_row(),
            placed: vec![],
            held: None,
            menu: None,
            laid: None,
            current: None,
            going: None,
            all_top: false,
            dismissing: None,
        }
    }

    pub fn show(&mut self, shown: Shown, width: f32, window: &Window, cx: &mut Context<Self>) {
        self.width = width;
        let font = window.text_system().resolve_font(&font(mono()));
        let char_w = window.text_system().ch_advance(font, code_small()).unwrap_or(code_px(8.));
        let room = px(width) - code_px(GUTTER + EDGE);
        shown.text.borrow_mut().wrap((room / char_w) as usize);
        let old = self.shown.replace(shown);
        let now = self.shown.as_ref();
        if old.as_ref().map(|old| &old.owner) != now.map(|now| &now.owner) {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.cursor = 0;
            (self.mark, self.picking, self.menu) = (None, None, None);
            (self.all_top, self.dismissing) = (false, None);
        } else if let (Some(old), Some(now)) = (&old, now)
            && !Rc::ptr_eq(&old.text, &now.text)
        {
            self.cursor = self.cursor.min(now.text.borrow().lines().saturating_sub(1));
            (self.mark, self.picking) = (None, None);
        }
        self.meet_findings(old.as_ref().and_then(|old| old.findings.as_ref()), cx);
        self.lay(window, cx);
        let Some(Shown { owner: Owner::Session(session), text, .. }) = &self.shown else { return };
        let Some(writing) = &mut self.writing else { return };
        if writing.session != *session {
            return self.finish(cx);
        }
        let text = text.borrow();
        writing.lines = writing.anchor.track(&text);
    }

    fn hold(&mut self) {
        let Some(shown) = &self.shown else { return };
        let top = -self.scroll.0.borrow().base_handle.offset().y;
        let row = match spot((top / self.row).round() as usize, self.placed.iter().copied()) {
            _ if top <= px(0.) => return,
            Spot::Row(row) => row,
            Spot::Card { at, .. } => self.placed[at].0.saturating_sub(1),
        };
        self.held = shown.text.borrow().line_of(row);
    }

    fn session(&self) -> Option<SessionId> {
        match self.shown.as_ref()?.owner {
            Owner::Session(session) => Some(session),
            _ => None,
        }
    }

    fn block(&self, line: usize) -> Option<Range<usize>> {
        self.session()?;
        self.shown.as_ref()?.text.borrow().block(line)
    }

    fn picked(&self) -> Option<Range<usize>> {
        let (from, to) = match (self.picking, self.mark) {
            (Some(picking), _) => picking,
            (None, Some(mark)) => (mark, self.cursor),
            (None, None) => return None,
        };
        Some(from.min(to)..from.max(to) + 1)
    }

    fn reach(&self, from: usize, to: usize) -> usize {
        let Some(block) = self.block(from) else { return from };
        let first = block.start.max(from.saturating_sub(MAX_LINES - 1));
        to.clamp(first, (block.end - 1).min(from + MAX_LINES - 1))
    }

    fn extend(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.block(self.cursor).is_none() {
            return self.step(by, cx);
        }
        let mark = self.mark.unwrap_or(self.cursor);
        let to = self.reach(mark, self.cursor.saturating_add_signed(by));
        self.step(to as isize - self.cursor as isize, cx);
        self.mark = Some(mark);
    }

    fn annotate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.picked();
        let Some(session) = self.session() else { return };
        let known = self.model.read(cx).comments_of(session).iter().find(|comment| {
            let lines = comment.lines.as_ref();
            lines.is_some_and(|lines| match &range {
                Some(range) => lines == range,
                None => lines.end == self.cursor + 1,
            })
        });
        match known.cloned() {
            Some(comment) => self.edit(&comment, window, cx),
            None => self.start(range.unwrap_or(self.cursor..self.cursor + 1), window, cx),
        }
    }

    fn start(&mut self, lines: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(shown)) = (self.session(), &self.shown) else { return };
        let anchor = Anchor::at(&shown.text.borrow(), lines.clone());
        let Some(anchor) = anchor else { return };
        self.cursor = lines.end - 1;
        if !act(&self.model, cx, |m| m.can_comment(session)) {
            return cx.notify();
        }
        self.write(session, None, String::new(), (anchor, Some(lines)), window, cx);
    }

    fn edit(&mut self, comment: &Comment, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session() else { return };
        let place = (comment.anchor.clone(), comment.lines.clone());
        self.write(session, Some(comment.id), comment.text.clone(), place, window, cx);
    }

    fn write(
        &mut self,
        session: SessionId,
        id: Option<u32>,
        before: String,
        (anchor, lines): (Anchor, Option<Range<usize>>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish(cx);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(|| t!(comments.hint), 4, cx);
            input.set_text(before.clone(), cx);
            input
        });
        window.focus(&input.focus_handle(cx), cx);
        (self.mark, self.picking, self.reveal) = (None, None, true);
        self.writing = Some(Writing { session, id, before, anchor, lines, input });
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let Some(writing) = self.writing.take() else { return };
        cx.notify();
        let text = writing.input.read(cx).text().trim().to_owned();
        if text.is_empty() || text == writing.before {
            return;
        }
        let (session, anchor) = (writing.session, writing.anchor.clone());
        act(&self.model, cx, |m| match writing.id {
            Some(id) if m.edit_comment(session, id, text.clone()) => {}
            _ => m.comment(session, anchor, text),
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(cx);
        window.focus(&self.focus, cx);
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.writing = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn drop_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(range) = self.picked().filter(|_| self.picking.is_some()) else { return };
        self.picking = None;
        self.start(range, window, cx);
    }

    fn offer(
        &mut self,
        line: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target(line) else { return };
        if !self.picked().is_some_and(|picked| picked.contains(&line)) {
            (self.cursor, self.mark) = (line, None);
        }
        window.focus(&self.focus, cx);
        let (this, that, other) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
        let comment = Choice::new("edit", t!(comments.add), move |window, cx| {
            let _ = this.update(cx, |this, cx| this.annotate(window, cx));
        });
        let open = Choice::new("file", t!(explorer.open), move |window, cx| {
            let _ = that.update(cx, |that, cx| that.open(line, window, cx));
        });
        let outside = Choice::new("code", t!(editor.open), move |_, cx| {
            let _ = other.update(cx, |other, cx| other.edit_outside(line, cx));
        });
        let comment = comment.keys(shortcut(&Annotate, cx)).enabled(self.block(line).is_some());
        let open = open.keys(shortcut(&Confirm, cx));
        let outside = outside.keys(shortcut(&OpenInEditor, cx)).enabled(target.is_ok());
        let comment = self.session().map(|_| comment);
        let groups = vec![comment.into_iter().chain([open, outside]).collect()];
        let menu = ContextMenu::open(at, groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    fn cards(&self, window: &Window, cx: &App) -> Vec<Card> {
        let laid = self.laid.iter().flat_map(|laid| laid.cards.iter().cloned());
        let (Some(session), Some(shown)) = (self.session(), &self.shown) else {
            return laid.collect();
        };
        let text = shown.text.borrow();
        let place = |lines: &Option<Range<usize>>, anchor: &Anchor| match lines {
            Some(lines) => text.row_of(lines.end),
            None => {
                let file = text.files().into_iter().find(|file| file.path == anchor.path());
                file.map_or(0, |file| text.row_of(file.lines.start + 1))
            }
        };
        let writing = self.writing.as_ref().filter(|writing| writing.session == session);
        let all = self.model.read(cx).comments_of(session).iter();
        let all = all.filter(|comment| writing.and_then(|w| w.id) != Some(comment.id));
        let comments = all.map(|comment| Card {
            before: place(&comment.lines, &comment.anchor),
            rows: rows(2 + comment.outdated as usize + self.high(&comment.text, window)),
            what: What::Comment(Rc::new(comment.clone())),
        });
        let mut cards: Vec<_> = laid.chain(comments).collect();
        cards.extend(writing.map(|writing| Card {
            before: place(&writing.lines, &writing.anchor),
            rows: rows(WRITING_ROWS),
            what: What::Writing,
        }));
        cards.sort_by_key(|card| card.before);
        cards
    }

    fn high(&self, text: &str, window: &Window) -> usize {
        let run = TextRun {
            len: text.len(),
            font: font(sans()),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let room = px(self.width - 2. * (CARD_X + CARD_PAD) - 4.);
        let text = SharedString::from(text.to_owned());
        let lines = window.text_system().shape_text(
            text,
            px(TYPOGRAPHY_BASE_SIZE_PX),
            &[run],
            Some(room),
            None,
        );
        let lines = lines.map_or(1, |lines| {
            lines.iter().map(|line| line.wrap_boundaries().len() + 1).sum::<usize>()
        });
        lines.clamp(1, BODY_ROWS)
    }

    fn card(&self, card: &Card, part: usize, cx: &mut Context<Self>) -> Div {
        let body = match &card.what {
            What::Comment(comment) => self.comment(comment, cx),
            What::Writing => self.editor(cx),
            What::Finding(ix) => self.finding(*ix, cx),
            What::More(n) => self.more(*n, cx),
        };
        let height = code_row() * card.rows as f32;
        let body = body
            .absolute()
            .top(code_row() * -(part as f32) + px(3.))
            .left(px(CARD_X))
            .right(px(CARD_X))
            .h(height - px(6.))
            .block_mouse_except_scroll()
            .font_family(sans())
            .text_size(TEXT)
            .line_height(LINE)
            .whitespace_normal();
        div().relative().h(code_row()).w_full().child(body)
    }

    fn comment(&self, comment: &Rc<Comment>, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = comment.id;
        let kept = comment.clone();
        let edit = icon_button(("edit-comment", id), "edit", t!(comments.edit), Look::Ghost, true);
        let edit = edit.size(px(24.)).on_click(cx.listener(move |this, _, window, cx| {
            this.edit(&kept, window, cx);
        }));
        let remove =
            icon_button(("remove-comment", id), "trash", t!(comments.remove), Look::Ghost, true);
        let remove = remove.size(px(24.)).on_click(cx.listener(move |this, _, window, cx| {
            if let Some(session) = this.session() {
                act(&this.model, cx, |m| m.remove_comments(session, |c| c.id == id));
            }
            window.focus(&this.focus, cx);
        }));
        let outdated = comment.outdated.then(|| {
            badge(t!(comments.outdated), COLOR_SEMANTIC_CHECKPOINT)
                .id(("outdated", id))
                .text_size(SMALL)
                .tooltip(|_, cx| tip_view(t!(comments.outdated_note).into(), cx))
        });
        let place = muted().flex_1().min_w_0().truncate().text_size(SMALL);
        let place = place.child(comment.anchor.place());
        let head = div().h(px(24.)).flex_none().flex().items_center().gap_1();
        let head = head.children(outdated).child(place).child(edit).child(remove);
        let quote = comment.outdated.then(|| {
            let line = comment.anchor.first_line().to_owned();
            muted().flex_none().h(LINE).truncate().font_family(mono()).text_size(SMALL).child(line)
        });
        card()
            .id(("comment", id))
            .border_color(COLOR_BORDER_STRONG)
            .px(px(CARD_PAD))
            .py_0p5()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(head)
            .children(quote)
            .child(
                div()
                    .id(("comment-text", id))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(comment.text.clone()),
            )
    }

    fn editor(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let base = card()
            .id("writing")
            .key_context("Composer")
            .border_color(fade(COLOR_ACCENT_CERENKOV, 0.5));
        let Some(writing) = &self.writing else { return base };
        let place = muted().flex_1().min_w_0().truncate().text_size(SMALL);
        let place = place.child(match writing.lines {
            Some(_) => writing.anchor.place(),
            None => t!(comments.outdated).to_owned(),
        });
        let save = button("save-comment", t!(comments.save), Look::Soft, true).h(px(26.));
        let leave = button("leave-comment", t!(comments.leave), Look::Ghost, true).h(px(26.));
        let foot = div().flex_none().flex().items_center().gap_1().child(place);
        let foot = foot
            .child(leave.on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))))
            .child(save.on_click(cx.listener(|this, _, window, cx| this.save(window, cx))));
        base.on_action(cx.listener(|this, _: &Send, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.leave(window, cx)))
            .p_2()
            .flex()
            .flex_col()
            .justify_between()
            .child(writing.input.clone())
            .child(foot)
    }

    fn plus(&self, line: usize, always: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let keys = shortcut(&Annotate, cx);
        let about: SharedString = format!("{} ({keys})", t!(comments.add)).into();
        div()
            .id(("annotate", line))
            .absolute()
            .left(px(4.))
            .top(px(1.))
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_BADGE))
            .bg(COLOR_ACCENT_CERENKOV)
            .cursor_pointer()
            .aria_label(t!(comments.add))
            .when(!always, |d| d.invisible().group_hover("line", |s| s.visible()))
            .when(self.writing.is_none() && self.picking.is_none(), |d| {
                d.tooltip(move |_, cx| tip_view(about.clone(), cx))
            })
            .child(glyph("plus", 13., COLOR_TEXT_ON_ACCENT))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    this.picking = Some((line, line));
                    cx.notify();
                }),
            )
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        self.mark = None;
        let Some(shown) = &self.shown else { return };
        let text = shown.text.borrow();
        let last = text.lines().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
        let row = text.row_of(self.cursor);
        drop(text);
        self.reveal = false;
        self.aim = Some(row);
        cx.notify();
    }

    fn open(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(line) else { return };
        self.cursor = line;
        cx.notify();
        match target {
            Ok(Ask { root, path, line, .. }) => {
                let open = OpenFile { root, path, lines: line.map(|line| line..=line) };
                window.dispatch_action(Box::new(open), cx);
            }
            Err(trouble) => act(&self.model, cx, |m| m.fail(trouble)),
        }
    }

    fn edit_outside(&mut self, line: usize, cx: &mut Context<Self>) {
        match self.target(line) {
            Some(Ok(ask)) => editor::open(ask, &self.model, cx),
            Some(Err(trouble)) => act(&self.model, cx, |m| m.fail(trouble)),
            None => cx.propagate(),
        }
    }

    fn target(&self, line: usize) -> Option<Result<Ask, Live>> {
        let shown = self.shown.as_ref()?;
        let target = shown.text.borrow().target(line)?;
        let name = crate::text::clean(&target.path.to_string_lossy(), 200);
        let root = shown.root.clone().filter(|root| root.path().is_dir());
        Some(match root {
            None => Err(live!(changes.folder_gone)),
            Some(root) if root.join(&target.path).symlink_metadata().is_ok() => {
                Ok(Ask::new(root, target.path, target.line))
            }
            Some(_) if target.deleted => Err(live!(changes.file_deleted, file = name)),
            Some(_) => Err(live!(changes.file_gone, file = name)),
        })
    }

    fn row(&self, ix: usize, line: usize, row: Row, on: bool, cx: &mut Context<Self>) -> Line {
        let look = line_look(row.kind);
        let code = matches!(row.kind, LineKind::Added | LineKind::Removed | LineKind::Context);
        let can = code && self.session().is_some();
        let first = row.number.is_some();
        let writing = self.writing.as_ref().and_then(|writing| writing.lines.clone());
        let held = self.picked().or(writing).is_some_and(|lines| lines.contains(&line));
        let known = self.session().is_some_and(|session| {
            let mut all = self.model.read(cx).comments_of(session).iter();
            all.any(|c| c.lines.as_ref().is_some_and(|lines| lines.contains(&line)))
        });
        let mark = self.mark_of(line).map(color_of);
        let bar = if held || known { Some(COLOR_ACCENT_CERENKOV) } else { mark };
        let bar = bar.map(|color| div().absolute().left_0().top_0().w(px(3.)).h_full().bg(color));
        let picking = self.picking.is_some();
        let plus = (can && first).then(|| self.plus(line, on || held && picking, cx));
        paint(ix, row, look)
            .relative()
            .group("line")
            .when(on || held, |d| d.bg(fade(COLOR_ACCENT_CERENKOV, 0.22)))
            .cursor_pointer()
            .when(!on && !held, |d| d.hover(|s| s.bg(fade(COLOR_ACCENT_CERENKOV, 0.12))))
            .children(bar)
            .children(plus)
            .on_click(cx.listener(move |this, _, window, cx| this.open(line, window, cx)))
            .when(can, |d| {
                d.on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    let Some((from, to)) = this.picking else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    let reached = this.reach(from, line);
                    if reached != to {
                        this.picking = Some((from, reached));
                        cx.notify();
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.offer(line, ev.position, window, cx);
                }),
            )
    }
}

fn rows(lines: usize) -> usize {
    (px(LINE_PX) * lines as f32 / code_row()).ceil() as usize
}

type Line = Stateful<gpui::Div>;

fn paint(ix: usize, row: Row, (color, background): (gpui::Rgba, gpui::Rgba)) -> Line {
    div()
        .id(ix)
        .h(code_row())
        .w_full()
        .flex()
        .whitespace_nowrap()
        .text_color(color)
        .bg(background)
        .child(
            div()
                .w(code_px(GUTTER))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.lay(window, cx);
        let cards: Rc<[Card]> = self.cards(window, cx).into();
        let shown = self.shown.as_ref();
        let rows = shown.map_or(0, |s| s.text.borrow().len() + s.truncated as usize);
        let rows = rows + cards.iter().map(|card| card.rows).sum::<usize>();
        let taken = |cards: &[Card]| cards.iter().map(|card| card.rows).sum::<usize>();
        self.row = code_row();
        self.placed = cards.iter().map(|card| (card.before, card.rows)).collect();
        if let Some((line, shown)) = self.held.take().zip(shown) {
            let row = shown.text.borrow().row_of(line);
            let above = cards.partition_point(|card| card.before <= row);
            let at = row + taken(&cards[..above]);
            self.scroll.scroll_to_item_strict(at, ScrollStrategy::Top);
        }
        if let Some(row) = self.aim.take() {
            let above = cards.partition_point(|card| card.before <= row);
            let at = row + taken(&cards[..above]);
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
        let own = cards.iter().position(|card| matches!(card.what, What::Writing));
        if let Some(own) = own.filter(|_| std::mem::take(&mut self.reveal)) {
            let last = cards[own].before + taken(&cards[..=own]);
            self.scroll.scroll_to_item(last - 1, ScrollStrategy::Nearest);
        }
        self.arrive(&cards);
        let focused = self.focus.is_focused(window);
        let context = if focused { "DiffList" } else { "Comments" };
        let rows = uniform_list(
            "diff",
            rows,
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let Some(shown) = &this.shown else { return vec![] };
                let text = shown.text.clone();
                let text = text.borrow();
                let spot = |ix| spot(ix, cards.iter().map(|card| (card.before, card.rows)));
                let rows = range.clone().filter_map(|ix| match spot(ix) {
                    Spot::Row(row) => Some(row),
                    Spot::Card { .. } => None,
                });
                let (first, last) = (rows.clone().min(), rows.max());
                if let Some((first, last)) = first.zip(last) {
                    text.look(&(first..last + 1), cx.entity_id(), cx);
                }
                let start = range.start;
                let focused = this.focus.is_focused(window);
                range
                    .map(|ix| {
                        let row = match spot(ix) {
                            Spot::Row(row) => row,
                            Spot::Card { at, part } if part == 0 || ix == start => {
                                return this.card(&cards[at], part, cx).into_any_element();
                            }
                            Spot::Card { .. } => return div().h(code_row()).into_any_element(),
                        };
                        if let Some(line) = text.line_of(row) {
                            let on = focused && line == this.cursor;
                            return this.row(ix, line, text.row(row), on, cx).into_any_element();
                        }
                        {
                            let (kind, text) = (LineKind::Hunk, t!(changes.missing));
                            let row = Row { kind, text, number: None, styles: vec![] };
                            paint(ix, row, line_look(kind)).into_any_element()
                        }
                    })
                    .collect::<Vec<AnyElement>>()
            }),
        );
        div()
            .id("changes")
            .key_context(context)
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
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| {
                this.edit_outside(this.cursor, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.extend(-1, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.extend(1, cx)))
            .on_action(cx.listener(|this, _: &Annotate, window, cx| this.annotate(window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| match this.mark.take() {
                Some(_) => cx.notify(),
                None => cx.propagate(),
            }))
            .capture_any_mouse_up(cx.listener(|this, _, window, cx| this.drop_pick(window, cx)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.drop_pick(window, cx)),
            )
            .size_full()
            .font_family(mono())
            .text_size(code_small())
            .child(rows.track_scroll(&self.scroll).size_full())
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_take_their_own_rows_between_the_lines() {
        let cards = [(2, 3), (2, 1), (4, 2)];
        let spots: Vec<_> = (0..11).map(|ix| spot(ix, cards.into_iter())).collect();
        let card = |at, part| Spot::Card { at, part };
        let expected = [
            Spot::Row(0),
            Spot::Row(1),
            card(0, 0),
            card(0, 1),
            card(0, 2),
            card(1, 0),
            Spot::Row(2),
            Spot::Row(3),
            card(2, 0),
            card(2, 1),
            Spot::Row(4),
        ];
        assert_eq!(spots, expected);
    }
}
