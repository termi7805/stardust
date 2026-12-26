use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    App, Context, Entity, MouseButton, MouseMoveEvent, Pixels, Point, Rgba, ScrollHandle,
    SharedString, StyleRefinement, Subscription, Window, div, point, prelude::*, px,
};
use stardust_texts::t;

use self::{
    board::Board,
    sparks::{Sparks, Stream},
    timeline::Timeline,
};
use super::{
    act,
    answer::Answers,
    changes::ChangesPanel,
    shell::center_width,
    widgets::{Look as Tone, button, floating, muted, placeholder, text_width},
};
use crate::{
    graph::{Asks, Graph, State, Step},
    layout::{CARD_H, Chips, MARGIN, NODE_W, Places, SLOT_H, Side, chips, columns, levels},
    model::{Changes, Model},
    route::{Ends, Rect, Routes, Spot},
    text::now_ms,
    theme::*,
};

mod board;
mod source;
mod sparks;
mod timeline;

const ZOOM: std::ops::RangeInclusive<f32> = 0.5..=1.5;
const CHROME: f32 = 260.;
const FOOT: f32 = 72.;
const HELPFUL: f32 = 900.;
const SPARE: f32 = 120.;
const STILL: f32 = 4.;
const HEAD: f32 = 52.;
const FIELD: f32 = 82.;
const SEND: f32 = 30.;
const CHOICE: f32 = 36.;
const TALLEST: f32 = 440.;

struct Scene {
    graph: Rc<Graph>,
    selected: Option<usize>,
    now: u64,
    zoom: f32,
    size: Spot,
    cards: Vec<(usize, Rect)>,
    groups: Vec<Group>,
    cables: Vec<Cable>,
}

struct Group {
    agent: usize,
    rows: Vec<(usize, usize)>,
    chips: Chips,
    shown: Vec<(usize, Rect)>,
    toggle: Option<Rect>,
}

struct Cable {
    path: Vec<Spot>,
    label: SharedString,
    look: Look,
    back: bool,
    live: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    color: Rgba,
    width: f32,
    dashed: bool,
}

struct Drag {
    step: SharedString,
    grab: Point<Pixels>,
    from: Point<Pixels>,
    lift: f32,
    moving: bool,
}

pub struct Dag {
    model: Entity<Model>,
    places: HashMap<SharedString, Places>,
    routes: Routes,
    open: HashSet<(SharedString, SharedString)>,
    drag: Option<Drag>,
    zoom: f32,
    scroll: ScrollHandle,
    scene: Rc<Scene>,
    board: Entity<Board>,
    sparks: Entity<Sparks>,
    timeline: Entity<Timeline>,
    width: f32,
    shown: Option<(SharedString, f32)>,
    _bounds: Subscription,
}

fn state_color(state: State) -> Rgba {
    match state {
        State::Pending => COLOR_SEMANTIC_QUEUED,
        State::Working => COLOR_SEMANTIC_RUNNING,
        State::Waiting => COLOR_SEMANTIC_CHECKPOINT,
        State::Done => COLOR_SEMANTIC_VERIFIED,
        State::Stopped => COLOR_TEXT_MUTED,
        State::Failed => COLOR_SEMANTIC_FAULT,
    }
}

fn look(from: &Step, to: &Step, back: bool) -> Look {
    let color = |state, alpha| fade(state_color(state), alpha);
    let plain = |color, width| Look { color, width, dashed: false };
    match (from.state, to.state) {
        _ if back => Look { color: fade(COLOR_SYNTAX_KEYWORD, 0.6), width: 1.4, dashed: true },
        (_, State::Pending) => Look { color: COLOR_BORDER_STRONG, width: 1.4, dashed: true },
        (_, State::Working) => plain(color(State::Working, 0.5), 1.6),
        (_, State::Waiting) => plain(color(State::Waiting, 0.6), 1.6),
        (_, State::Failed) => plain(color(State::Failed, 0.6), 1.6),
        (_, state) => plain(color(state, 0.45), 1.6),
    }
}

impl Scene {
    fn build(
        graph: Rc<Graph>,
        selected: Option<usize>,
        places: &Places,
        routes: &mut Routes,
        open: impl Fn(&SharedString) -> bool,
        (width, zoom): (f32, f32),
    ) -> Self {
        let steps = &graph.steps;
        let mut rects: Vec<Rect> = vec![];
        let mut node = HashMap::new();
        let (mut cards, mut slots) = (vec![], vec![]);
        for ix in graph.main() {
            let Some(place) = places.slot(&steps[ix].id) else { continue };
            let lift = lift(steps[ix].state);
            let card = Rect { y: place.y + lift, h: place.h - 2. * lift, ..place };
            node.insert(ix, rects.len());
            rects.push(card);
            cards.push((ix, card));
            slots.push(place);
        }
        let mut groups = vec![];
        let mut branches = vec![];
        for (row, &(agent, card)) in cards.iter().enumerate() {
            let rows = graph.branch(agent);
            if rows.is_empty() {
                continue;
            }
            let near: Vec<Rect> =
                slots.iter().enumerate().filter(|(ix, _)| *ix != row).map(|(_, r)| *r).collect();
            let depths: Vec<usize> = rows.iter().map(|r| r.1).collect();
            let chips = chips(card, &depths, &near, width, open(&steps[agent].id));
            let skip = usize::from(chips.side == Side::Over);
            let shown: Vec<_> = rows[..chips.shown]
                .iter()
                .enumerate()
                .map(|(line, &(ix, depth))| (ix, chips.row(line + skip, depth)))
                .collect();
            let toggle = match chips.side {
                Side::Beside => (rows.len() > crate::layout::CHIPS).then_some(chips.shown),
                _ => Some(0),
            };
            let toggle = toggle.map(|line| chips.row(line, 0));
            if chips.side == Side::Beside {
                for (&(ix, rect), &(_, depth)) in shown.iter().zip(&rows) {
                    if depth == 0 {
                        branches.push((agent, ix));
                    }
                    node.insert(ix, rects.len());
                    rects.push(rect);
                }
                rects.extend(toggle);
            }
            groups.push(Group { agent, rows, chips, shown, toggle });
        }
        let links = graph.links.iter().filter_map(|l| {
            let (from, to) = (graph.index(&l.from)?, graph.index(&l.to)?);
            let joined = node.contains_key(&from) && node.contains_key(&to) && from != to;
            joined.then(|| (from, to, l.label.clone()))
        });
        let mut links: Vec<_> = links.collect();
        let pairs: Vec<(usize, usize)> = links.iter().map(|l| (l.0, l.1)).collect();
        let (_, mut back) = levels(steps.len(), &pairs);
        links.extend(branches.into_iter().map(|(from, to)| (from, to, "".into())));
        back.resize(links.len(), false);
        let ends: Vec<Ends> = links
            .iter()
            .zip(&back)
            .map(|(l, &back)| Ends { from: node[&l.0], to: node[&l.1], back })
            .collect();
        let paths = routes.of(&ends, &rects);
        let cables: Vec<Cable> = links
            .into_iter()
            .zip(paths)
            .zip(back)
            .map(|(((from, to, label), path), back)| {
                let (from, to) = (&steps[from], &steps[to]);
                let live = to.state == State::Working && !back;
                Cable { path, label, look: look(from, to, back), back, live }
            })
            .collect();
        let lists = groups.iter().map(|g| g.chips.rect);
        let spots = rects.iter().chain(&slots).copied().chain(lists);
        let corners = spots.map(|r| (r.right(), r.bottom()));
        let bends = cables.iter().flat_map(|c| c.path.iter().copied());
        let size =
            corners.chain(bends).fold((0f32, 0f32), |far, p| (far.0.max(p.0), far.1.max(p.1)));
        let size = (size.0 + MARGIN, size.1 + FOOT);
        Self { graph, selected, now: now_ms(), zoom, size, cards, groups, cables }
    }

    fn streams(&self) -> Vec<Stream> {
        let live = self.cables.iter().filter(|c| c.live);
        live.map(|c| Stream::new(c.path.clone())).collect()
    }
}

fn seen(scroll: &ScrollHandle, zoom: f32) -> Option<Rect> {
    let (bounds, offset) = (scroll.bounds(), scroll.offset());
    let [x, y, w, h] = [-offset.x, -offset.y, bounds.size.width, bounds.size.height]
        .map(|side| f32::from(side) / zoom);
    (w > 0. && h > 0.).then(|| Rect { x, y, w, h }.grown(SPARE))
}

fn tall(step: &Step, zoom: f32, window: &Window) -> f32 {
    let room = (NODE_W - 24.) * zoom * 0.9;
    match &step.asks {
        None => SLOT_H,
        Some(Asks::Answer(questions)) if zoom >= 1. => {
            let lines = |text: &String| {
                let lines = text.lines().map(|line| (text_width(line, window) / room).ceil());
                lines.map(|n| n.max(1.)).sum::<f32>() * f32::from(LINE)
            };
            let fields: f32 = questions.iter().map(|text| lines(text) + FIELD).sum();
            ((HEAD + fields + SEND) / zoom).min(TALLEST).ceil()
        }
        Some(_) => SLOT_H + CHOICE,
    }
}

fn lift(state: State) -> f32 {
    if state.open() { 0. } else { (SLOT_H - CARD_H) / 2. }
}

impl Dag {
    pub fn new(
        model: Entity<Model>,
        answers: Answers,
        changes: Entity<ChangesPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe_in(&model, window, |this, model, changes, window, cx| {
            let ticks = changes.intersects(Changes::CLOCK) && {
                let moves = |s: &Step| matches!(s.state, State::Working | State::Waiting);
                this.scene.graph.steps.iter().any(moves)
            };
            let mask = Changes::JOBS | Changes::VIEW | Changes::STATUS | Changes::DIFF;
            if source::shown(model.read(cx)) && (ticks || changes.intersects(mask)) {
                this.refresh(window, cx);
            } else if changes.intersects(Changes::VIEW) {
                this.sparks.update(cx, |sparks, cx| sparks.show(vec![], 1., cx));
            }
        })
        .detach();
        let _bounds = cx.observe_window_bounds(window, |this, window, cx| {
            if source::shown(this.model.read(cx)) {
                this.refresh(window, cx);
            }
        });
        let graph = Rc::new(Graph { id: "".into(), steps: vec![], links: vec![] });
        let scene = Scene::build(
            graph.clone(),
            None,
            &Places::default(),
            &mut Routes::default(),
            |_| false,
            (0., 1.),
        );
        let (scene, dag, scroll) = (Rc::new(scene), cx.weak_entity(), ScrollHandle::new());
        let asks = board::Asking { model: model.clone(), answers, changes };
        let mut this = Self {
            model,
            places: HashMap::new(),
            routes: Routes::default(),
            open: HashSet::new(),
            drag: None,
            zoom: 1.,
            board: cx.new(|_| Board::new(dag.clone(), asks, scene.clone(), scroll.clone())),
            sparks: cx.new(|cx| Sparks::new(scroll.clone(), window, cx)),
            scroll,
            timeline: cx.new(|_| Timeline::new(dag, graph)),
            scene,
            width: center_width(window),
            shown: None,
            _bounds,
        };
        this.refresh(window, cx);
        this
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(graph) = source::graph(model) else { return };
        let selected = source::selected(model).and_then(|id| graph.index(&id));
        let seen = f32::from(self.scroll.bounds().size.height);
        let guess = f32::from(window.viewport_size().height) - CHROME;
        let height = if seen > 0. { seen } else { guess };
        let width = center_width(window);
        let fresh = graph.id != self.scene.graph.id;
        let places = self.places.entry(graph.id.clone()).or_default();
        let tall = |ix: usize| tall(&graph.steps[ix], self.zoom, window);
        places.arrange(&graph, tall, columns(width), height);
        self.rebuild(Rc::new(graph), selected, width, cx);
        if fresh {
            self.look_at_work(height);
        }
    }

    fn rebuild(
        &mut self,
        graph: Rc<Graph>,
        selected: Option<usize>,
        width: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(places) = self.places.get(&graph.id) else { return };
        let (id, open) = (graph.id.clone(), &self.open);
        let open = |step: &SharedString| open.contains(&(id.clone(), step.clone()));
        let room = (width, self.zoom);
        let scene = Scene::build(graph.clone(), selected, places, &mut self.routes, open, room);
        let streams = scene.streams();
        self.scene = Rc::new(scene);
        let scene = self.scene.clone();
        self.board.update(cx, |board, cx| board.show(scene, cx));
        self.sparks.update(cx, |sparks, cx| sparks.show(streams, self.zoom, cx));
        self.timeline.update(cx, |line, cx| line.show(graph, selected, self.width - 40., cx));
        cx.notify();
    }

    fn again(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (graph, selected) = (self.scene.graph.clone(), self.scene.selected);
        self.rebuild(graph, selected, center_width(window), cx);
    }

    fn look_at_work(&mut self, height: f32) {
        let steps = &self.scene.graph.steps;
        let open = self.scene.cards.iter().find(|(ix, _)| steps[*ix].state.open());
        let y = open.map_or(0., |(_, card)| (card.bottom() * self.zoom - height * 0.7).max(0.));
        self.scroll.set_offset(point(px(0.), px(-y)));
    }

    pub fn answers(&self) -> bool {
        self.zoom >= 1.
    }

    pub fn fit(&mut self, width: f32, window: &Window, cx: &mut Context<Self>) {
        if self.width != width {
            self.width = width;
            self.again(window, cx);
        }
        let open = self.model.read(cx).aside().and(self.scene.selected);
        let open = open.map(|ix| (self.scene.graph.steps[ix].id.clone(), width));
        if self.shown != open {
            self.shown = open;
            self.reveal(width);
        }
    }

    fn reveal(&self, width: f32) {
        let selected = self.scene.selected.filter(|_| self.shown.is_some());
        let card = self.scene.cards.iter().find(|(ix, _)| Some(*ix) == selected);
        let Some((_, card)) = card else { return };
        let (z, offset) = (self.zoom, self.scroll.offset());
        let height = f32::from(self.scroll.bounds().size.height);
        let shift = |from: f32, to: f32, offset: Pixels, room: f32| {
            let far = (room - MARGIN - to * z).min(f32::from(offset));
            px(far.max(MARGIN - from * z).min(0.))
        };
        let x = shift(card.x, card.right(), offset.x, width);
        let y = if height > 0. { shift(card.y, card.bottom(), offset.y, height) } else { offset.y };
        self.scroll.set_offset(point(x, y));
    }

    fn select(&mut self, step: &str, cx: &mut App) {
        act(&self.model, cx, |m| source::select(m, step));
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take().filter(|drag| !drag.moving) {
            self.select(&drag.step, cx);
        }
    }

    fn unfold(&mut self, step: &SharedString, window: &Window, cx: &mut Context<Self>) {
        let key = (self.scene.graph.id.clone(), step.clone());
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        self.again(window, cx);
    }

    fn grab(&mut self, step: &SharedString, at: Point<Pixels>, card: Rect) {
        let state = self.scene.graph.index(step).map(|ix| self.scene.graph.steps[ix].state);
        let origin = point(px(card.x), px(card.y)) * self.zoom;
        let lift = state.map_or(0., lift);
        self.drag =
            Some(Drag { step: step.clone(), grab: at - origin, from: at, lift, moving: false });
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        if !ev.dragging() {
            self.drag = None;
            return;
        }
        let gone = ev.position - drag.from;
        drag.moving |= f32::from(gone.x).hypot(f32::from(gone.y)) > STILL;
        if !drag.moving {
            return;
        }
        let at = (ev.position - drag.grab) / self.zoom;
        let (x, y) = (f32::from(at.x).max(8.), (f32::from(at.y) - drag.lift).max(8. - drag.lift));
        let step = drag.step.clone();
        if let Some(places) = self.places.get_mut(&self.scene.graph.id) {
            places.put(step, (x, y));
        }
        self.again(window, cx);
    }

    fn set_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = ((zoom * 10.).round() / 10.).clamp(*ZOOM.start(), *ZOOM.end());
        self.refresh(window, cx);
        cx.notify();
    }

    fn zoom_controls(&self, help: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let z = self.zoom;
        floating()
            .absolute()
            .right_4()
            .bottom_4()
            .occlude()
            .p_1()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_NODE_CARD))
            .child(button("zoom-out", "−", Tone::Ghost, z > *ZOOM.start()).on_click(
                cx.listener(move |this, _, window, cx| this.set_zoom(z - 0.1, window, cx)),
            ))
            .child(
                div()
                    .w(px(42.))
                    .text_center()
                    .font_family(mono())
                    .text_size(SMALL)
                    .text_color(COLOR_TEXT_MUTED)
                    .child(format!("{:.0}%", z * 100.)),
            )
            .child(button("zoom-in", "+", Tone::Ghost, z < *ZOOM.end()).on_click(
                cx.listener(move |this, _, window, cx| this.set_zoom(z + 0.1, window, cx)),
            ))
            .child(button("reset", t!(graph.reset), Tone::Ghost, true).on_click(cx.listener(
                |this, _, window, cx| {
                    this.places.remove(&this.scene.graph.id);
                    this.zoom = 1.;
                    this.scroll.set_offset(Point::default());
                    this.refresh(window, cx);
                },
            )))
            .when(help, |d| d.child(muted().px_2().child(t!(graph.help))))
    }
}

impl Render for Dag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.scene.graph.steps.is_empty() {
            return placeholder(t!(graph.choose_job)).into_any_element();
        }
        let fill = || StyleRefinement::default().size_full();
        let (size, z) = (self.scene.size, self.zoom);
        let stage = div()
            .relative()
            .w(px(size.0 * z))
            .h(px(size.1 * z))
            .child(self.board.clone().cached(fill()))
            .child(self.sparks.clone());
        let line = self.timeline.read(cx).height();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_mouse_move(cx.listener(|this, ev, window, cx| this.on_move(ev, window, cx)))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
                    .child(
                        div()
                            .id("stage")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .child(stage),
                    )
                    .child(self.zoom_controls(self.width >= HELPFUL, cx)),
            )
            .child(div().flex_none().h(line).child(self.timeline.clone().cached(fill())))
            .into_any_element()
    }
}
