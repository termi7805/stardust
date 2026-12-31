use std::{ops::Range, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    AnyTooltip, App, Bounds, Context, CursorStyle, DispatchPhase, Div, ElementId, Entity,
    FocusHandle, GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, InspectorElementId,
    LayoutId, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, Rgba, SharedString, StyledText, Task, TextLayout, TransformationMatrix, Window,
    WrappedLineLayout, canvas, div, fill, point, prelude::*, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    finder::Finder,
    inline::{Chip, Goal, PAD, SLOT},
    markdown::Side,
    widgets::{tip_view, veil},
};
use crate::{files::Root, snippets::Snippets, theme::*};

const ICON: f32 = 14.;
const AIM: f32 = 0.35;
const EDGE: f32 = 24.;
const TIP_AFTER: Duration = Duration::from_millis(500);
const CHIP_SIDE: f32 = 3.;
const CHIP_INSET: f32 = 0.08;
const CHIP_ROUND: f32 = 5.;
const PULL_EVERY: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub entry: u64,
    block: usize,
    at: usize,
}

impl Place {
    pub fn new(entry: u64, block: usize, at: usize) -> Self {
        Self { entry, block, at }
    }

    pub fn start(entry: u64) -> Self {
        Self::new(entry, 0, 0)
    }

    pub fn is(&self, block: usize, at: usize) -> bool {
        (self.block, self.at) == (block, at)
    }

    pub fn is_after(&self, block: usize) -> bool {
        self.block > block
    }
}

pub struct Piece {
    pub lead: String,
    pub text: String,
    pub join: Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    Break,
    Line,
    Cell,
    Same,
}

struct Painted {
    entry: u64,
    block: usize,
    text: SharedString,
    layout: TextLayout,
    side: Side,
}

struct Tip {
    own: (u64, usize, usize),
    at: Point<Pixels>,
    shown: bool,
    _wait: Task<()>,
}

pub struct Selection {
    tip: Option<Tip>,
    list: ListState,
    focus: FocusHandle,
    ends: Option<(Place, Place)>,
    painted: Vec<Painted>,
    dragging: bool,
    mouse: Point<Pixels>,
    pull: Option<Task<()>>,
    snippets: Snippets,
    finder: Option<Arc<Finder>>,
    sought: Option<Place>,
    aiming: bool,
}

impl Selection {
    pub fn new(list: ListState, cx: &mut Context<Self>) -> Self {
        Self {
            tip: None,
            list,
            focus: cx.focus_handle(),
            ends: None,
            painted: vec![],
            dragging: false,
            mouse: Point::default(),
            pull: None,
            snippets: Snippets::default(),
            finder: None,
            sought: None,
            aiming: false,
        }
    }

    fn hover(
        this: &Entity<Self>,
        own: (u64, usize, usize),
        over: bool,
        at: Point<Pixels>,
        cx: &mut App,
    ) {
        let known = this.read(cx).tip.as_ref().is_some_and(|tip| tip.own == own);
        if known == over {
            return;
        }
        this.update(cx, |this, cx| {
            let shown = this.tip.take().is_some_and(|tip| tip.shown);
            if over {
                let wait = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TIP_AFTER).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(tip) = &mut this.tip {
                            tip.shown = true;
                            cx.notify();
                        }
                    });
                });
                this.tip = Some(Tip { own, at, shown: false, _wait: wait });
            }
            if shown {
                cx.notify();
            }
        });
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn seek(&mut self, finder: Option<Arc<Finder>>) {
        self.finder = finder;
    }

    pub fn finder(&self) -> Option<&Arc<Finder>> {
        self.finder.as_ref()
    }

    pub fn point_at(&mut self, place: Option<Place>) {
        (self.sought, self.aiming) = (place, place.is_some());
    }

    pub fn sought(&self) -> Option<Place> {
        self.sought
    }

    pub fn range(&self) -> Option<Range<Place>> {
        let (anchor, head) = self.ends?;
        (anchor != head).then(|| anchor.min(head)..anchor.max(head))
    }

    fn clicked(&self, entry: u64, block: usize) -> bool {
        let here = |(anchor, head): (Place, Place)| {
            anchor == head && (head.entry, head.block) == (entry, block)
        };
        self.ends.is_some_and(here)
    }

    pub fn cover(&mut self, blocks: usize, cx: &mut Context<Self>) {
        let place = |block, at| Place { entry: 0, block, at };
        self.set(blocks.checked_sub(1).map(|last| (place(0, 0), place(last, usize::MAX))), cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.dragging = false;
        self.set(None, cx);
    }

    fn set(&mut self, ends: Option<(Place, Place)>, cx: &mut Context<Self>) {
        let before = self.range();
        self.ends = ends;
        if self.range() != before {
            cx.notify();
        }
    }

    fn nearest(&self, position: Point<Pixels>) -> Option<&Painted> {
        let top = |p: &Painted| p.layout.bounds().top();
        let above = self.painted.iter().rfind(|p| top(p) <= position.y).or(self.painted.first())?;
        let mut level = self.painted.iter().filter(|p| top(p) == top(above));
        let first = level.next();
        level.rfind(|p| p.layout.bounds().left() <= position.x).or(first)
    }

    fn place(&self, mut position: Point<Pixels>) -> Option<Place> {
        let view = self.list.viewport_bounds();
        position.y = position.y.min(view.bottom()).max(view.top());
        let near = self.nearest(position)?;
        let at = near.text.floor_char_boundary(index_at(&near.layout, near.side, position));
        Some(Place { entry: near.entry, block: near.block, at })
    }

    fn press(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.tip = None;
        if ev.click_count > 1 {
            self.dragging = false;
            let ends = self.nearest(ev.position).and_then(|near| {
                let at = near
                    .layout
                    .index_for_position(unshifted(&near.layout, near.side, ev.position))
                    .ok()?;
                let pick = if ev.click_count == 2 { word_at } else { line_at };
                let range = pick(&near.text, at);
                let place = |at| Place { entry: near.entry, block: near.block, at };
                Some((place(range.start), place(range.end)))
            });
            return self.set(ends, cx);
        }
        let head = self.place(ev.position);
        let anchor = self.ends.filter(|_| ev.modifiers.shift).map(|(anchor, _)| anchor);
        (self.dragging, self.mouse) = (head.is_some(), ev.position);
        self.set(anchor.or(head).zip(head), cx);
    }

    fn reach(&mut self, cx: &mut Context<Self>) {
        if let (Some((anchor, _)), Some(head)) = (self.ends, self.place(self.mouse)) {
            self.set(Some((anchor, head)), cx);
        }
    }

    fn drag(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        self.mouse = ev.position;
        self.reach(cx);
        if self.pull.is_none() && self.outside() != px(0.) {
            self.pull = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PULL_EVERY).await;
                    if !this.update(cx, Self::pull).unwrap_or(false) {
                        break;
                    }
                }
            }));
        }
    }

    fn outside(&self) -> Pixels {
        let view = self.list.viewport_bounds();
        (self.mouse.y - view.bottom()).max(px(0.)) + (self.mouse.y - view.top()).min(px(0.))
    }

    fn pull(&mut self, cx: &mut Context<Self>) -> bool {
        let outside = self.outside();
        if !self.dragging || outside == px(0.) {
            self.pull = None;
            return false;
        }
        self.reach(cx);
        self.list.scroll_by((outside * 0.5).max(px(-60.)).min(px(60.)));
        cx.notify();
        true
    }
}

pub fn aim(selection: &Entity<Selection>, spot: Bounds<Pixels>, cx: &mut App) {
    let far = selection.update(cx, |s, _| {
        std::mem::take(&mut s.aiming).then(|| too_far(spot, s.list.viewport_bounds()))
    });
    let Some(far) = far.filter(|far| *far != px(0.)) else { return };
    let selection = selection.clone();
    cx.defer(move |cx| {
        selection.update(cx, |s, cx| {
            s.list.scroll_by(far);
            cx.notify();
        });
    });
}

fn too_far(spot: Bounds<Pixels>, view: Bounds<Pixels>) -> Pixels {
    if spot.top() >= view.top() + px(EDGE) && spot.bottom() <= view.bottom() - px(EDGE) {
        return px(0.);
    }
    spot.top() - view.top() - (view.size.height * AIM).min(px(300.))
}

pub fn surface(selection: &Entity<Selection>, rows: impl IntoElement, cx: &mut App) -> Div {
    let focus = selection.update(cx, |s, _| {
        s.painted.clear();
        s.snippets.sweep();
        s.focus.clone()
    });
    let selection = selection.clone();
    let mouse = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (down, moved) = (selection.clone(), selection.clone());
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let inside = hitbox.is_hovered(window);
                    down.update(cx, |s, cx| if inside { s.press(ev, cx) } else { s.clear(cx) });
                }
            });
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && moved.read(cx).dragging {
                    moved.update(cx, |s, cx| s.drag(ev, cx));
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    selection.update(cx, |s, _| s.dragging = false);
                }
            });
        },
    );
    div().relative().track_focus(&focus).child(mouse.absolute().size_full()).child(rows)
}

pub struct Pieces {
    selection: Entity<Selection>,
    entry: u64,
    blocks: usize,
    told: bool,
}

impl Pieces {
    pub fn new(selection: Entity<Selection>, entry: u64) -> Self {
        Self { selection, entry, blocks: 0, told: false }
    }

    pub fn telling(mut self) -> Self {
        self.told = true;
        self
    }

    pub fn after(mut self, blocks: usize) -> Self {
        self.blocks = blocks;
        self
    }

    pub fn entry(&self) -> u64 {
        self.entry
    }

    pub fn add(
        &mut self,
        text: impl Into<SharedString>,
        styles: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Selectable {
        let text = text.into();
        let block = self.blocks;
        self.blocks += 1;
        Selectable {
            selection: self.selection.clone(),
            entry: self.entry,
            block,
            styled: StyledText::new(text.clone()).with_highlights(styles),
            text,
            icons: vec![],
            links: vec![],
            root: None,
            label: None,
            side: Side::Left,
            chips: vec![],
            told: self.told,
        }
    }
}

pub struct Selectable {
    selection: Entity<Selection>,
    entry: u64,
    block: usize,
    text: SharedString,
    styled: StyledText,
    icons: Vec<(usize, &'static str)>,
    links: Vec<(Range<usize>, Goal)>,
    root: Option<Root>,
    label: Option<String>,
    side: Side,
    chips: Vec<(Range<usize>, Chip)>,
    told: bool,
}

impl Selectable {
    pub fn code(mut self, label: &str) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn chips(mut self, chips: Vec<(Range<usize>, Chip)>) -> Self {
        let mono = chips.iter().map(|(range, _)| (range.clone(), mono()));
        self.styled = self.styled.with_font_family_overrides(mono);
        self.chips = chips;
        self
    }

    pub fn side(mut self, side: Side) -> Self {
        self.side = side;
        self
    }

    pub fn icons(mut self, icons: Vec<(usize, &'static str)>) -> Self {
        self.icons = icons;
        self
    }

    pub fn links(mut self, links: Vec<(Range<usize>, Goal)>, root: Option<&Root>) -> Self {
        (self.links, self.root) = (links, root.cloned());
        self
    }
}

impl Element for Selectable {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Vec<(Hitbox, usize)>);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if let Some(label) = self.label.take() {
            let (place, view) = ((self.entry, self.block), window.current_view());
            let styles = self
                .selection
                .update(cx, |s, cx| s.snippets.styles(place, &self.text, &label, view, cx));
            self.styled = StyledText::new(self.text.clone()).with_highlights(styles);
        }
        self.styled.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled.prepaint(id, inspector, bounds, state, window, cx);
        let whole = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut links = vec![];
        for (ix, (range, ..)) in self.links.iter().enumerate() {
            for quad in quads(self.styled.layout(), self.side, range) {
                links.push((window.insert_hitbox(quad, HitboxBehavior::Normal), ix));
            }
        }
        let shown = self.selection.read(cx).tip.as_ref().filter(|tip| tip.shown);
        let own = shown.filter(|tip| (tip.own.0, tip.own.1) == (self.entry, self.block));
        if self.told
            && let Some((ix, at)) = own.map(|tip| (tip.own.2, tip.at))
            && let Some((_, goal)) = self.links.get(ix)
        {
            let view = tip_view(goal.told(self.root.as_ref()).into(), cx);
            window.set_tooltip(AnyTooltip {
                view,
                mouse_position: at,
                check_visible_and_update: Rc::new(|_, _, _| true),
            });
        }
        (whole, links)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        (hitbox, links): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_cursor_style(CursorStyle::IBeam, hitbox);
        for (range, chip) in &self.chips {
            for quad in quads(self.styled.layout(), self.side, range) {
                window.paint_quad(chip_quad(quad, *chip));
            }
        }
        for (hitbox, ix) in links.drain(..) {
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
            let ((_, goal), root) = (self.links[ix].clone(), self.root.clone());
            if self.told {
                let (own, hitbox) = ((self.entry, self.block, ix), hitbox.clone());
                let selection = self.selection.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let over = hitbox.is_hovered(window) && ev.pressed_button.is_none();
                        Selection::hover(&selection, own, over, ev.position, cx);
                    }
                });
            }
            let (selection, entry, block) = (self.selection.clone(), self.entry, self.block);
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                let left = phase == DispatchPhase::Bubble && ev.button == MouseButton::Left;
                if left && hitbox.is_hovered(window) && selection.read(cx).clicked(entry, block) {
                    selection.update(cx, |s, cx| s.clear(cx));
                    goal.open(root.as_ref(), window, cx);
                }
            });
        }
        let layout = self.styled.layout().clone();
        let selection = self.selection.read(cx);
        let range = selection.range();
        let range = range.and_then(|range| part(&range, self.entry, self.block, &self.text));
        let sought = selection.sought;
        let found = selection.finder.as_ref().map_or(vec![], |finder| finder.find(&self.text));
        let mut covers: Vec<_> = found
            .into_iter()
            .map(|range| {
                let own = sought == Some(Place::new(self.entry, self.block, range.start));
                (range, own)
            })
            .map(|(range, own)| (range, found_color(own), own))
            .collect();
        covers.extend(range.map(|range| (range, fade(COLOR_ACCENT_CERENKOV, 0.3), false)));
        if covers.is_empty() {
            self.styled.paint(id, inspector, bounds, state, &mut (), window, cx);
        } else {
            let _ = layout.paint_background(window, cx);
            for (range, color, own) in covers {
                let quads = quads(&layout, self.side, &range);
                if let Some(quad) = quads.first().filter(|_| own) {
                    aim(&self.selection, *quad, cx);
                }
                quads.into_iter().for_each(|quad| window.paint_quad(fill(quad, color)));
            }
            let _ = layout.paint_foreground(window, cx);
        }
        for (at, icon) in &self.icons {
            let Some(from) = quads(&layout, self.side, &(*at..at + 1)).first().map(|q| q.origin)
            else {
                continue;
            };
            let side = px(ICON);
            let top = from.y + (layout.line_height() - side) / 2.;
            let spot = Bounds::new(point(from.x, top), size(side, side));
            let (still, blue) = (TransformationMatrix::unit(), COLOR_ACCENT_CERENKOV.into());
            let _ = window.paint_svg(spot, (*icon).into(), None, still, blue, cx);
        }
        let text = self.text.clone();
        let painted =
            Painted { entry: self.entry, block: self.block, text, layout, side: self.side };
        self.selection.update(cx, |s, _| s.painted.push(painted));
    }
}

fn chip_quad(mut quad: Bounds<Pixels>, chip: Chip) -> PaintQuad {
    let inset = quad.size.height * CHIP_INSET;
    quad.origin.y += inset;
    quad.size.height -= inset * 2.;
    quad.origin.x -= px(CHIP_SIDE);
    quad.size.width += px(CHIP_SIDE * 2.);
    let fill = fill(quad, veil(0.09)).corner_radii(px(CHIP_ROUND));
    match chip {
        Chip::Code => fill,
        Chip::Key => fill.border_widths(px(1.)).border_color(COLOR_BORDER_ACTIVE),
    }
}

pub fn found_color(own: bool) -> Rgba {
    match own {
        true => fade(COLOR_ACCENT_CERENKOV, 0.45),
        false => fade(COLOR_SEMANTIC_CHECKPOINT, 0.28),
    }
}

fn shift(side: Side, room: Pixels, used: Pixels) -> Pixels {
    match side {
        Side::Left => px(0.),
        Side::Center => (room - used) / 2.,
        Side::Right => room - used,
    }
}

fn unshifted(layout: &TextLayout, side: Side, mut position: Point<Pixels>) -> Point<Pixels> {
    if side == Side::Left {
        return position;
    }
    let (bounds, line_height) = (layout.bounds(), layout.line_height());
    let mut top = bounds.top();
    for line in layout.line_layouts() {
        let bottom = top + line.size(line_height).height;
        if position.y < bottom {
            let row = ((position.y - top) / line_height).max(0.) as usize;
            let width = row_ends(&line).nth(row).map_or(px(0.), |(from, to)| to - from);
            position.x -= shift(side, bounds.size.width, width);
            break;
        }
        top = bottom;
    }
    position
}

fn row_ends(line: &WrappedLineLayout) -> impl Iterator<Item = (Pixels, Pixels)> {
    let x = |i: usize| line.unwrapped_layout.x_for_index(i);
    let wraps = line.wrap_boundaries().iter();
    let ends = wraps
        .map(move |b| x(line.runs()[b.run_ix].glyphs[b.glyph_ix].index))
        .chain([line.unwrapped_layout.width]);
    ends.scan(px(0.), |from, to| Some((std::mem::replace(from, to), to)))
}

fn index_at(layout: &TextLayout, side: Side, position: Point<Pixels>) -> usize {
    let position = unshifted(layout, side, position);
    let line_height = layout.line_height();
    let mut at = position - layout.bounds().origin;
    at = point(at.x.max(px(0.)), at.y.max(px(0.)));
    let mut start = 0;
    for line in layout.line_layouts() {
        let height = line.size(line_height).height;
        if at.y < height {
            let (Ok(index) | Err(index)) = line.closest_index_for_position(at, line_height);
            return start + index;
        }
        at.y -= height;
        start += line.len() + 1;
    }
    start.saturating_sub(1)
}

fn quads(layout: &TextLayout, side: Side, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let line_height = layout.line_height();
    let (mut start, mut origin) = (0, layout.bounds().origin);
    let mut quads = vec![];
    for line in layout.line_layouts() {
        let own = line_quads(&line, start, range, origin, line_height);
        let widths: Vec<_> = match side {
            Side::Left => vec![],
            _ if own.is_empty() => vec![],
            _ => row_ends(&line).map(|(from, to)| to - from).collect(),
        };
        quads.extend(own.into_iter().map(|mut quad| {
            let row = ((quad.top() - origin.y) / line_height).round() as usize;
            if let Some(width) = widths.get(row) {
                quad.origin.x += shift(side, layout.bounds().size.width, *width);
            }
            quad
        }));
        origin.y += line.size(line_height).height;
        start += line.len() + 1;
    }
    quads
}

pub fn line_quads(
    line: &WrappedLineLayout,
    start: usize,
    range: &Range<usize>,
    origin: Point<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if range.start > start + line.len() || range.end <= start {
        return vec![];
    }
    let wraps = line.wrap_boundaries().iter();
    let ends = wraps.map(|b| line.runs()[b.run_ix].glyphs[b.glyph_ix].index).chain([line.len()]);
    let mut quads = vec![];
    let mut row_start = 0;
    for (row, end) in ends.enumerate() {
        let from = range.start.max(start + row_start);
        let to = range.end.min(start + end);
        let breaks = end == line.len() && from == to && range.end > to;
        if from < to || breaks {
            let x = |i: usize| line.unwrapped_layout.x_for_index(i);
            let left = x(from - start) - x(row_start);
            let width = (x(to - start) - x(from - start)).max(px(4.));
            let at = origin + point(left, line_height * row as f32);
            quads.push(Bounds::new(at, size(width, line_height)));
        }
        row_start = end;
    }
    quads
}

fn part(range: &Range<Place>, entry: u64, block: usize, text: &str) -> Option<Range<usize>> {
    let here = (entry, block);
    let (first, last) = (range.start, range.end);
    if here < (first.entry, first.block) || here > (last.entry, last.block) {
        return None;
    }
    let from = if here == (first.entry, first.block) { first.at } else { 0 };
    let to = if here == (last.entry, last.block) { last.at } else { text.len() };
    let part = text.floor_char_boundary(from)..text.floor_char_boundary(to);
    (!part.is_empty()).then_some(part)
}

pub fn copied(
    range: &Range<Place>,
    entries: impl IntoIterator<Item = (u64, Vec<Piece>)>,
) -> String {
    let several = (range.start.entry, range.start.block) != (range.end.entry, range.end.block);
    let mut out = String::new();
    for (entry, pieces) in entries {
        let mut first = true;
        for (block, piece) in pieces.iter().enumerate() {
            let Some(part) = part(range, entry, block, &piece.text) else { continue };
            if !out.is_empty() {
                out.push_str(match piece.join {
                    _ if first => "\n\n",
                    Join::Break => "\n\n",
                    Join::Line => "\n",
                    Join::Cell => "\t",
                    Join::Same => "",
                });
            }
            if several && part.start == 0 {
                out.push_str(&piece.lead);
            }
            out.push_str(&piece.text[part]);
            first = false;
        }
    }
    out.replace([SLOT, PAD], "")
}

fn word_at(text: &str, at: usize) -> Range<usize> {
    let mut words = text.split_word_bound_indices().map(|(start, w)| start..start + w.len());
    words.find(|word| word.contains(&at)).unwrap_or(text.len()..text.len())
}

fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    start..text[at..].find('\n').map_or(text.len(), |i| at + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(entry: u64, block: usize, at: usize) -> Place {
        Place { entry, block, at }
    }

    fn piece(lead: &str, text: &str, gap: bool) -> Piece {
        let join = if gap { Join::Break } else { Join::Line };
        Piece { lead: lead.into(), text: text.into(), join }
    }

    fn talk() -> Vec<(u64, Vec<Piece>)> {
        let answer = vec![
            piece("", "Título", false),
            piece("", "Un párrafo", true),
            piece("- ", "uno", false),
            piece("- ", "dos", false),
        ];
        vec![(4, vec![piece("", "Hola", false)]), (5, vec![]), (6, answer)]
    }

    #[test]
    fn a_selection_covers_whole_blocks_between_its_ends() {
        let range = place(4, 0, 2)..place(6, 1, 3);
        assert_eq!(part(&range, 3, 0, "antes"), None);
        assert_eq!(part(&range, 4, 0, "Hola"), Some(2..4));
        assert_eq!(part(&range, 6, 0, "medio"), Some(0..5));
        assert_eq!(part(&range, 6, 1, "final"), Some(0..3));
        assert_eq!(part(&range, 6, 2, "después"), None);
    }

    #[test]
    fn a_text_that_changed_never_splits_a_letter() {
        let range = place(1, 0, 2)..place(1, 0, 90);
        assert_eq!(part(&range, 1, 0, "añil"), Some(1..5));
        assert_eq!(part(&range, 1, 0, "a"), None);
    }

    #[test]
    fn copying_keeps_breaks_and_bullets() {
        let all = place(4, 0, 0)..place(6, 3, 3);
        assert_eq!(copied(&all, talk()), "Hola\n\nTítulo\n\nUn párrafo\n- uno\n- dos");
        let middle = place(6, 1, 3)..place(6, 2, 2);
        assert_eq!(copied(&middle, talk()), "párrafo\n- un");
    }

    #[test]
    fn copying_leaves_out_what_only_gives_room() {
        let text = format!("{SLOT}{SLOT}a {PAD}b{PAD} c");
        let all = place(1, 0, 0)..place(1, 0, text.len());
        assert_eq!(copied(&all, [(1, vec![piece("", &text, false)])]), "a b c");
    }

    #[test]
    fn copying_inside_a_bullet_leaves_the_dash_out() {
        assert_eq!(copied(&(place(6, 2, 0)..place(6, 2, 3)), talk()), "uno");
        assert_eq!(copied(&(place(6, 2, 3)..place(6, 3, 0)), talk()), "");
    }

    #[test]
    fn what_is_found_is_left_away_from_the_edges() {
        let view = Bounds::new(point(px(0.), px(100.)), size(px(500.), px(400.)));
        let far =
            |top: f32| too_far(Bounds::new(point(px(0.), px(top)), size(px(9.), px(20.))), view);
        assert_eq!((far(124.), far(456.)), (px(0.), px(0.)));
        assert_eq!((far(100.), far(490.)), (px(-140.), px(250.)));
    }

    #[test]
    fn a_double_click_takes_the_word_and_a_triple_the_line() {
        let text = "El token_dos caduca\ny ñu";
        assert_eq!(&text[word_at(text, 5)], "token_dos");
        assert_eq!(&text[word_at(text, 22)], "ñu");
        assert_eq!(word_at(text, text.len()), text.len()..text.len());
        assert_eq!(&text[line_at(text, 5)], "El token_dos caduca");
        assert_eq!(&text[line_at(text, 20)], "y ñu");
    }
}
