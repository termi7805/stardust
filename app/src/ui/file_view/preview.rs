use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui::{
    Action, AnyElement, App, BorderStyle, ClipboardItem, Context, Corners, Div, ElementId, Entity,
    FocusHandle, Focusable, ListAlignment, ListOffset, ListState, Role, Task, Window, canvas, div,
    fill, list, outline, prelude::*, relative,
};
use stardust_texts::t;

use super::{Doc, FileView, Move};
use crate::{
    files::Root,
    page::Page,
    scale::{Part, keep},
    settings::{Reading, Settings},
    sheet::{Motion, Sheet},
    syntax::Lang,
    text::{clean, live},
    theme::*,
    ui::{
        act,
        input::{Copy, SelectAll},
        markdown::{
            Gauge, Kind, Length, Shot, Side,
            document::{Document, MAX_BYTES, Place},
            pictures::{self, Look, Pictures},
            within, wrap,
        },
        select::{Join, Pieces, Selection, copied, surface},
        widgets::{self, *},
    },
};

const PAUSE: Duration = Duration::from_millis(120);
const TEXT_W: f32 = 780.;
const COPIED_FOR: Duration = Duration::from_millis(1500);
const SPLIT_W: f32 = 760.;
const EDGE: f32 = 24.;
const SHOT_GAP: f32 = 4.;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct OpenSection {
    pub path: Option<PathBuf>,
    pub name: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Refused {
    TooBig,
    TooMuch,
}

pub struct Preview {
    root: Root,
    path: PathBuf,
    wanted: Option<Arc<Page>>,
    stale: bool,
    document: Option<Arc<Document>>,
    refused: Option<Refused>,
    fresh: bool,
    list: ListState,
    seen: ListOffset,
    aim: Option<f64>,
    selection: Entity<Selection>,
    pictures: Entity<Pictures>,
    reading: Option<Task<()>>,
    copied: Option<(usize, Task<()>)>,
}

impl Focusable for Preview {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.selection.read(cx).focus().clone()
    }
}

impl Preview {
    fn new(root: Root, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let list = keep(ListState::new(0, ListAlignment::Top, px(400.)), Part::Interface, cx);
        let selection = cx.new(|cx| Selection::new(list.clone(), cx));
        let pictures = cx.new(Pictures::new);
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        cx.observe(&pictures, |_, _, cx| cx.notify()).detach();
        Self {
            root,
            path,
            wanted: None,
            stale: true,
            document: None,
            refused: None,
            fresh: false,
            list,
            seen: ListOffset::default(),
            aim: None,
            selection,
            pictures,
            reading: None,
            copied: None,
        }
    }

    fn follow(&mut self, page: &Arc<Page>, path: &Path, cx: &mut Context<Self>) {
        if self.path != path {
            (self.path, self.wanted) = (path.to_owned(), None);
            self.reading = None;
        }
        if self.wanted.as_ref().is_some_and(|wanted| Arc::ptr_eq(wanted, page)) {
            return;
        }
        self.stale = true;
        let mut hurry = self.wanted.replace(page.clone()).is_none();
        if self.reading.is_some() {
            return;
        }
        self.reading = Some(cx.spawn(async move |this, cx| {
            loop {
                if !std::mem::take(&mut hurry) {
                    cx.background_executor().timer(PAUSE).await;
                }
                let asked = this.update(cx, |this, cx| {
                    let old = this.document.clone();
                    let sizes = this.pictures.read(cx).sizes().clone();
                    Some((this.wanted.clone()?, this.root.clone(), this.path.clone(), old, sizes))
                });
                let Ok(Some((page, root, path, old, sizes))) = asked else { return };
                let text = cx.update(|cx| cx.text_system().clone());
                let read = cx.background_spawn(async move {
                    let place = Place::new(&root, &path).measuring(Gauge::new(text));
                    let document = Document::read(&page.text, &place).ok_or_else(|| {
                        let big = page.text.len() > MAX_BYTES;
                        if big { Refused::TooBig } else { Refused::TooMuch }
                    });
                    let same = document.as_ref().ok().zip(old).map(|(new, old)| new.same(&old));
                    let new = document.as_ref().ok();
                    let sizes = new.map(|new| pictures::measured(new, &root, &sizes));
                    let sizes = sizes.unwrap_or_default();
                    (page, document, same, sizes)
                });
                let (page, document, same, sizes) = read.await;
                let more = this.update(cx, |this, cx| {
                    this.pictures.update(cx, |pictures, _| pictures.learn(sizes));
                    this.stale = !this.wanted.as_ref().is_some_and(|now| Arc::ptr_eq(now, &page));
                    this.receive(document, same.unwrap_or_default(), cx);
                    if !this.stale {
                        this.reading = None;
                    }
                    this.stale
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn receive(
        &mut self,
        document: Result<Document, Refused>,
        (head, tail): (usize, usize),
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let document = match document {
            Ok(document) => document,
            Err(refused) => {
                self.refused = Some(refused);
                return;
            }
        };
        let old = self.document.as_ref().map_or(0, |old| old.blocks.len());
        let new = document.blocks.len();
        if (old, new) != (head, head) {
            self.selection.update(cx, |selection, cx| selection.clear(cx));
            self.list.splice(head..old - tail, new - head - tail);
        }
        let gone = self.document.replace(Arc::new(document));
        cx.background_spawn(async move { drop(gone) }).detach();
        (self.refused, self.fresh) = (None, true);
        self.pictures.update(cx, |pictures, cx| pictures.check(&self.root, cx));
    }

    fn span(&self, ix: usize) -> Option<(f64, f64)> {
        let spots = &self.document.as_ref()?.spots;
        let start = spots.get(ix)?.from.start as f64;
        let end = spots.get(ix + 1).map_or(spots[ix].from.end, |next| next.from.start) as f64;
        Some((start, (end - start).max(1.)))
    }

    fn at_end(&self) -> bool {
        let last = self.list.item_count().checked_sub(1);
        let last = last.and_then(|last| self.list.bounds_for_item(last));
        let bottom = self.list.viewport_bounds().bottom();
        last.is_some_and(|last| last.bottom() <= bottom + px(1.))
    }

    fn reach(&mut self, at: f64) {
        let Some(document) = &self.document else { return };
        let ix = document.block_at(at.max(0.) as usize);
        let Some((start, len)) = self.span(ix) else { return };
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
        if let Some(bounds) = self.list.bounds_for_item(ix) {
            let share = ((at - start) / len).clamp(0., 1.) as f32;
            let offset_in_item = bounds.size.height * share;
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item });
        } else {
            self.aim = Some(at);
        }
    }

    fn settle(&mut self) -> bool {
        let aim = self.aim.take();
        if let Some(at) = aim {
            self.reach(at);
            self.aim = None;
        }
        self.seen = self.list.logical_scroll_top();
        aim.is_some()
    }

    fn reached(&self) -> Option<f64> {
        let ListOffset { item_ix, offset_in_item } = self.list.logical_scroll_top();
        let (start, len) = self.span(item_ix)?;
        let height = self.list.bounds_for_item(item_ix).map_or(px(0.), |b| b.size.height);
        let share = if height > px(0.) { offset_in_item / height } else { 0. };
        Some(start + f64::from(share.clamp(0., 1.)) * len)
    }

    fn pace(
        &mut self,
        sheet: &mut Sheet,
        paced: &mut Option<f64>,
        section: &mut Option<String>,
        height: Option<f64>,
    ) {
        let Some(document) = &self.document else { return };
        let fresh = std::mem::take(&mut self.fresh);
        if fresh && height.is_some() {
            *paced = None;
        } else if fresh && paced.is_some() {
            self.seen = self.list.logical_scroll_top();
        }
        let asked = section.take().and_then(|name| document.section(&name));
        if let Some(ix) = asked {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
            if let Some((at, _)) = self.span(ix) {
                sheet.show_top(at, height.unwrap_or_default());
            }
            *paced = Some(sheet.top);
            return;
        }
        let page_height = self.list.viewport_bounds().size.height.to_f64() / px(LINE_PX).to_f64();
        if height.is_none() && sheet.is_moving() && page_height > 0. {
            sheet.place(page_height);
        }
        let height = height.unwrap_or(page_height);
        if *paced != Some(sheet.top) {
            if self.stale {
                return;
            }
            let last = sheet.last_top(height);
            if last > 0. && sheet.top >= last - 0.01 && height > 0. {
                self.list.scroll_to_end();
            } else {
                self.reach(sheet.top_at());
            }
        } else if self.list.logical_scroll_top() != self.seen {
            match self.reached() {
                Some(_) if self.at_end() => sheet.top = sheet.last_top(height),
                Some(at) => sheet.show_top(at, height),
                None => {}
            }
        }
        *paced = Some(sheet.top);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let range = self.selection.read(cx).range();
        let Some((range, document)) = range.zip(self.document.as_ref()) else {
            return cx.propagate();
        };
        let pieces = document.blocks.iter().flat_map(|block| block.clone().into_pieces());
        let text = copied(&range, [(0, pieces.collect())]);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn copy_code(&mut self, first: usize, cx: &mut Context<Self>) {
        let Some(document) = &self.document else { return };
        let mut code = String::new();
        for block in document.blocks.iter().skip(first) {
            let Kind::Code { ends, .. } = &block.kind else { break };
            if !ends.first && block.join != Join::Same {
                code.push('\n');
            }
            code.push_str(&block.inline.text);
            if ends.last {
                break;
            }
        }
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        let wait = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        });
        self.copied = Some((first, wait));
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let pieces = self.document.as_ref().map_or(0, |document| document.pieces);
        self.selection.update(cx, |selection, cx| selection.cover(pieces, cx));
    }

    fn travel(&mut self, Move(motion, _): &Move, cx: &mut Context<Self>) {
        let page = self.list.viewport_bounds().size.height - px(LINE_PX);
        match motion {
            Motion::Up => self.list.scroll_by(px(-LINE_PX * 3.)),
            Motion::Down => self.list.scroll_by(px(LINE_PX * 3.)),
            Motion::PageUp => self.list.scroll_by(-page),
            Motion::PageDown => self.list.scroll_by(page),
            Motion::Top => self.list.scroll_to(ListOffset::default()),
            Motion::Bottom => self.list.scroll_to_end(),
            _ => {}
        }
        cx.notify();
    }
}

fn paper(preview: &Entity<Preview>) -> Div {
    let (copy, all, travel) = (preview.clone(), preview.clone(), preview.clone());
    div()
        .size_full()
        .key_context("FilePage")
        .on_action(move |_: &Copy, _, cx| copy.update(cx, Preview::copy))
        .on_action(move |_: &SelectAll, _, cx| all.update(cx, Preview::select_all))
        .on_action(move |go: &Move, _, cx| travel.update(cx, |this, cx| this.travel(go, cx)))
        .child(preview.clone())
}

struct Sheaf {
    view: Entity<Preview>,
    copied: Option<usize>,
    document: Arc<Document>,
    root: Root,
    selection: Entity<Selection>,
    pictures: Entity<Pictures>,
}

impl Sheaf {
    fn copyable(&self, ix: usize, inside: Div, _: &mut App) -> Div {
        let (view, done) = (self.view.clone(), self.copied == Some(ix));
        let icon = if done { "check" } else { "copy" };
        let copy =
            icon_button(("copy-code", ix), icon, t!(viewer.copy_code), widgets::Look::Soft, true)
                .absolute()
                .top(px(6.))
                .right(px(6.))
                .when(!done, |d| d.opacity(0.).group_hover("code", |s| s.opacity(1.)))
                .focus_visible(|s| s.opacity(1.))
                .on_click(move |_, _, cx| view.update(cx, |this, cx| this.copy_code(ix, cx)));
        div().group("code").relative().child(inside).child(copy)
    }

    fn shot(&self, (ix, n): (usize, usize), shot: &Shot, cx: &mut App) -> AnyElement {
        let known = self.pictures.read(cx).sizes().get(&shot.path).copied();
        let Some(known) = known else {
            Pictures::find_out(&self.pictures, &shot.path, &self.root, cx);
            return muted().text_size(SMALL).child(shot.alt.clone()).into_any_element();
        };
        let Some(natural) = known.size else { return failed(&shot.alt).into_any_element() };
        let (pictures, root, path) = (self.pictures.clone(), self.root.clone(), shot.path.clone());
        let image = canvas(
            move |bounds, window, cx| {
                let shown = bounds.size.map(|side| f32::from(side) * window.scale_factor());
                let dots = pictures::dots(&path, natural, (shown.width, shown.height));
                Pictures::look(&pictures, &path, dots, &root, cx)
            },
            |bounds, look, window, _| match look {
                Look::Ready(image) => {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                }
                Look::Reading => window.paint_quad(fill(bounds, veil(0.03))),
                Look::Failed => window.paint_quad(outline(bounds, veil(0.12), BorderStyle::Dashed)),
            },
        );
        let frame = frame(natural, shot.size)
            .id(ElementId::Name(format!("shot-{ix}-{n}").into()))
            .role(Role::Image)
            .aria_label(shot.alt.clone())
            .child(image.size_full());
        let Some(goal) = shot.goal.clone() else { return frame.into_any_element() };
        let (root, told) = (self.root.clone(), goal.told(Some(&self.root)));
        frame
            .cursor_pointer()
            .tooltip(move |_, cx| tip_view(told.clone().into(), cx))
            .on_click(move |_, window, cx| goal.open(Some(&root), window, cx))
            .into_any_element()
    }

    fn row(&self, ix: usize, cx: &mut App) -> AnyElement {
        let Some(block) = self.document.blocks.get(ix) else { return div().into_any_element() };
        let (spot, shared) = (&self.document.spots[ix], self.document.shared[ix]);
        let inside = match &block.kind {
            Kind::Pictures(shots) => {
                let shots = shots.iter().enumerate().map(|(n, shot)| self.shot((ix, n), shot, cx));
                let shots: Vec<_> = shots.collect();
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(SHOT_GAP))
                    .map(|d| match block.side {
                        Side::Left => d,
                        Side::Center => d.justify_center(),
                        Side::Right => d.justify_end(),
                    })
                    .children(shots)
            }
            _ => {
                let mut pieces = Pieces::new(self.selection.clone(), 0).telling().after(spot.piece);
                let inside = within(block, &mut pieces, Some(&self.root));
                match &block.kind {
                    Kind::Code { ends, .. } => {
                        let inside = inside.bg(veil(0.05));
                        if ends.first { self.copyable(ix, inside, cx) } else { inside }
                    }
                    _ => inside,
                }
            }
        };
        let follows = matches!(block.kind, Kind::Row(_) | Kind::Code { .. });
        let gap = match (block.join, &block.kind) {
            _ if ix == 0 => px(EDGE),
            (Join::Break, Kind::Title(_) | Kind::Rule) => px(24.),
            (Join::Break, _) => px(14.),
            (Join::Line, _) if !follows => px(4.),
            _ => px(0.),
        };
        let (outer, inner) = block.layers.split_at(shared.min(block.layers.len()));
        let inside = div().pt(gap).child(wrap(inner, inside));
        let last = ix + 1 == self.document.blocks.len();
        let inside = div().w_full().max_w(px(TEXT_W)).child(wrap(outer, inside));
        div()
            .w_full()
            .px(px(EDGE))
            .when(last, |d| d.pb(px(EDGE)))
            .flex()
            .justify_center()
            .child(inside)
            .into_any_element()
    }
}

fn failed(name: &str) -> Div {
    muted().text_size(SMALL).child(t!(viewer.no_picture, name = clean(name, 200)))
}

fn frame(natural: (f32, f32), size: [Option<Length>; 2]) -> Div {
    let ratio = natural.0 / natural.1;
    let frame = div().flex_none().max_w_full();
    let (width, ratio) = match size {
        [Some(Length::Pixels(width)), Some(Length::Pixels(height))] => (width, width / height),
        [Some(Length::Pixels(width)), _] => (width, ratio),
        [Some(Length::Share(share)), _] => {
            return frame.w(relative(share)).aspect_ratio(ratio);
        }
        [None, Some(Length::Pixels(height))] => (height * ratio, ratio),
        [None, _] => (natural.0, ratio),
    };
    frame.w(px(width)).aspect_ratio(ratio)
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = div().size_full().min_h_0();
        let Some(document) = self.document.clone() else {
            return page.child(placeholder(t!(viewer.previewing)));
        };
        self.pictures.update(cx, |pictures, cx| pictures.sweep(cx));
        let sheaf = Sheaf {
            view: cx.entity(),
            copied: self.copied.as_ref().map(|(ix, _)| *ix),
            document,
            root: self.root.clone(),
            selection: self.selection.clone(),
            pictures: self.pictures.clone(),
        };
        let view = cx.entity();
        let rows = list(self.list.clone(), move |ix, _, cx: &mut App| sheaf.row(ix, cx));
        let settled = canvas(
            move |_, window, cx| {
                if view.update(cx, |this, _| this.settle()) {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        );
        let rows = surface(&self.selection, rows.size_full(), cx).size_full();
        page.font_family(sans())
            .text_size(TITLE)
            .line_height(px(22.))
            .child(rows.child(settled.absolute().size_0()))
    }
}

impl FileView {
    fn reads(&self, doc: &Doc, cx: &App) -> Reading {
        let refused = || doc.preview.as_ref().is_some_and(|p| p.read(cx).refused.is_some());
        match self.reading {
            Reading::Preview | Reading::Both if Lang::is_markdown(&doc.path) && !refused() => {
                self.reading
            }
            _ => Reading::Code,
        }
    }

    pub(super) fn is_split(&self, room: f32, cx: &App) -> bool {
        let both = |doc: &Doc| self.reads(doc, cx) == Reading::Both;
        room >= SPLIT_W && self.doc().is_some_and(both)
    }

    pub(super) fn read_as(
        &mut self,
        reading: Reading,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.doc().is_some_and(|doc| Lang::is_markdown(&doc.path)) {
            return;
        }
        self.reading = reading;
        window.focus(&self.focus, cx);
        cx.notify();
        let settings = Settings { markdown: reading, ..Settings::load() };
        if let Err(e) = settings.save() {
            act(&self.desk.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
    }

    pub(super) fn open_section(&mut self, ask: &OpenSection, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let here = |path: &PathBuf| doc.root.join(path) == doc.root.join(&doc.path);
        if ask.path.as_ref().is_none_or(here) {
            doc.section = Some(ask.name.clone());
            cx.notify();
        }
    }

    pub(super) fn pace(&mut self, cx: &mut Context<Self>) {
        if self.reading == Reading::Code {
            return;
        }
        let height = (self.reading == Reading::Both).then(|| self.height());
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let Some(page) = doc.sheet.page.as_ref().map(|(page, _)| page.clone()) else { return };
        if !Lang::is_markdown(&doc.path) {
            return;
        }
        let preview = doc.preview.get_or_insert_with(|| {
            let preview = cx.new(|cx| Preview::new(doc.root.clone(), doc.path.clone(), cx));
            cx.observe(&preview, |_, _, cx| cx.notify()).detach();
            preview
        });
        let (sheet, paced, section) = (&mut doc.sheet, &mut doc.paced, &mut doc.section);
        let seen = preview.read(cx).list.viewport_bounds();
        if height.is_none() && !seen.is_empty() {
            self.bounds = seen;
        }
        preview.update(cx, |preview, cx| {
            preview.follow(&page, &doc.path, cx);
            preview.pace(sheet, paced, section, height);
        });
    }

    pub(super) fn lags(&self) -> bool {
        let moved = |doc: &Doc| doc.paced.is_some_and(|paced| paced != doc.sheet.top);
        self.reading == Reading::Both && self.doc().is_some_and(moved)
    }

    pub(super) fn readings(&self, doc: &Doc, cx: &mut Context<Self>) -> Option<Div> {
        let choice =
            |id, label: &'static str, reading| {
                tab(id, label, self.reading == reading).h(px(24.)).px_2().text_size(SMALL).on_click(
                    cx.listener(move |this, _, window, cx| this.read_as(reading, window, cx)),
                )
            };
        Lang::is_markdown(&doc.path).then(|| {
            div()
                .flex_none()
                .flex()
                .gap_0p5()
                .child(choice("as-code", t!(viewer.as_code), Reading::Code))
                .child(choice("as-preview", t!(viewer.as_preview), Reading::Preview))
                .child(choice("as-both", t!(viewer.as_both), Reading::Both))
        })
    }

    pub(super) fn refusal(&self, doc: &Doc, cx: &App) -> Option<Div> {
        let refused = doc.preview.as_ref()?.read(cx).refused?;
        let text = match refused {
            Refused::TooBig => t!(viewer.preview_too_big, max = MAX_BYTES >> 20),
            Refused::TooMuch => t!(viewer.preview_too_much).into(),
        };
        (self.reading != Reading::Code)
            .then(|| muted().flex_none().mx_4().mb_2().text_size(SMALL).child(text))
    }

    pub(super) fn pages(&self, doc: &Doc, window: &Window, cx: &mut Context<Self>) -> Div {
        let whole = div().size_full().min_h_0();
        let preview = doc.preview.as_ref().map(paper);
        match (self.reads(doc, cx), preview) {
            (Reading::Preview, Some(preview)) => whole.child(preview.track_focus(&self.focus)),
            (Reading::Both, Some(preview)) => {
                let split = self.is_split(self.width_of(window, cx), cx);
                let half = || div().flex_1().min_w_0().min_h_0().overflow_hidden();
                let edge = half().border_color(COLOR_BORDER_SUBTLE);
                let edge = if split { edge.border_l_1() } else { edge.border_t_1() };
                whole
                    .flex()
                    .when(!split, |d| d.flex_col())
                    .child(half().child(self.body(cx)))
                    .child(edge.child(preview))
            }
            _ => whole.child(self.body(cx)),
        }
    }
}
