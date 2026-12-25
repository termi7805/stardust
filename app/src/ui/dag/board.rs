use std::rc::Rc;

use gpui::{
    Bounds, BoxShadow, Context, Div, FontWeight, MouseButton, MouseDownEvent, PathBuilder, Pixels,
    ScrollHandle, SharedString, Stateful, WeakEntity, Window, canvas, div, point, prelude::*, px,
};
use stardust_core::DiffStat;
use stardust_texts::t;

use super::{Cable, Dag, Group, Scene, seen, state_color};
use crate::{
    graph::{State, Step},
    layout::{CARD_H, Side},
    route::{Rect, along, around_path, length},
    text,
    theme::*,
    ui::widgets::*,
};

const LABEL_W: f32 = 68.;

pub struct Board {
    dag: WeakEntity<Dag>,
    scene: Rc<Scene>,
    scroll: ScrollHandle,
}

impl Board {
    pub fn new(dag: WeakEntity<Dag>, scene: Rc<Scene>, scroll: ScrollHandle) -> Self {
        Self { dag, scene, scroll }
    }

    pub fn show(&mut self, scene: Rc<Scene>, cx: &mut Context<Self>) {
        self.scene = scene;
        cx.notify();
    }

    fn placed(&self, rect: Rect) -> Div {
        let z = self.scene.zoom;
        div()
            .absolute()
            .left(px(rect.x * z))
            .top(px(rect.y * z))
            .w(px(rect.w * z))
            .h(px(rect.h * z))
    }

    fn time(&self, step: &Step) -> SharedString {
        match step.took(self.scene.now) {
            _ if step.state == State::Pending && step.waits => t!(graph.you).into(),
            _ if step.state == State::Pending => "".into(),
            Some(took) => text::duration(took).into(),
            None => "".into(),
        }
    }

    fn card(&self, ix: usize, rect: Rect) -> Stateful<Div> {
        let step = &self.scene.graph.steps[ix];
        let z = self.scene.zoom;
        let s = |n: f32| px(n * z);
        let color = state_color(step.state);
        let selected = self.scene.selected == Some(ix);
        let pending = step.state == State::Pending;
        let open = rect.h > CARD_H;
        let (dag, id) = (self.dag.clone(), step.id.clone());
        let border = match (step.state.open(), selected) {
            (true, _) => fade(color, if selected { 1. } else { 0.75 }),
            (false, true) => COLOR_BORDER_ACTIVE,
            (false, false) => COLOR_BORDER_SUBTLE,
        };
        let glow = |blur: f32, alpha: f32| {
            BoxShadow::new(px(0.), px(0.), fade(color, alpha).into()).blur_radius(s(blur))
        };
        let lit = matches!(step.state, State::Working | State::Waiting);
        let title = div()
            .flex()
            .items_center()
            .gap(s(9.))
            .child(
                div()
                    .size(s(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(s(RADIUS_BADGE))
                    .bg(fade(color, if pending { 0.07 } else { 0.14 }))
                    .child(glyph(step.icon, 14. * z, fade(color, if pending { 0.6 } else { 1. }))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(if open { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .text_color(match step.state {
                        State::Pending => fade(COLOR_TEXT_MUTED, 0.7),
                        State::Done | State::Stopped => fade(COLOR_TEXT_PRIMARY, 0.85),
                        _ => COLOR_TEXT_PRIMARY,
                    })
                    .child(step.name.clone()),
            )
            .when(!open && step.attempt > 1, |d| {
                d.child(glyph("refresh", 11. * z, COLOR_TEXT_MUTED))
                    .child(small(z).child(step.attempt.to_string()))
            })
            .child(small(z).child(self.time(step)));
        let tried = step.tries.len().div_ceil(2).max(step.attempt as usize);
        let foot = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(s(8.))
                .child(small(z).flex_1().min_w_0().truncate().map(|d| {
                    match (step.state, step.engine.is_empty()) {
                        (State::Working, false) => d.child(step.engine.clone()),
                        _ => d.text_color(color).child(step.label.clone()),
                    }
                }))
                .when(tried > 1, |d| {
                    let text = match step.tries.len() {
                        0 | 1 => t!(graph.attempt, n = tried),
                        _ => t!(graph.rounds, n = tried),
                    };
                    d.child(
                        small(z)
                            .flex()
                            .items_center()
                            .gap(s(4.))
                            .child(glyph("refresh", 11. * z, COLOR_TEXT_MUTED))
                            .child(text),
                    )
                })
                .child(diff(step.diff, z))
        };
        self.placed(rect)
            .id(("card", ix))
            .rounded(s(RADIUS_NODE_CARD - 2.))
            .border_1()
            .border_color(border)
            .bg(match (selected, pending) {
                (true, _) => COLOR_SURFACE_ELEVATED,
                (_, true) => COLOR_SURFACE_CHROME,
                _ => COLOR_SURFACE_PANEL,
            })
            .when(lit, |d| d.shadow(vec![glow(26., 0.2)]))
            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                dag.update(cx, |dag, cx| {
                    dag.grab(&id, ev.position, rect);
                    dag.select(&id, ev.click_count == 2, cx);
                })
                .ok();
            })
            .child(
                div()
                    .size_full()
                    .px(s(10.))
                    .py(s(8.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(title)
                    .when(open, |d| {
                        d.child(
                            div()
                                .px(s(8.))
                                .py(s(3.))
                                .rounded(s(RADIUS_BADGE))
                                .bg(COLOR_SURFACE_VOID)
                                .truncate()
                                .when(step.state == State::Working, |d| d.font_family(mono()))
                                .text_size(SMALL * z)
                                .text_color(fade(COLOR_TEXT_PRIMARY, 0.8))
                                .child(step.note.clone()),
                        )
                        .child(foot())
                    }),
            )
    }

    fn chip(&self, ix: usize, rect: Rect) -> Stateful<Div> {
        let step = &self.scene.graph.steps[ix];
        let z = self.scene.zoom;
        let color = state_color(step.state);
        let working = step.state == State::Working;
        let (dag, id) = (self.dag.clone(), step.id.clone());
        let border = if working { fade(color, 0.5) } else { COLOR_BORDER_STRONG };
        self.pill(("chip", ix), rect)
            .border_color(border)
            .child(div().flex_none().size(px(6. * z)).rounded_full().bg(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(SMALL * z)
                    .when(!working, |d| d.text_color(COLOR_TEXT_MUTED))
                    .child(step.name.clone()),
            )
            .child(small(z).child(self.time(step)))
            .on_click(move |ev, _, cx| {
                let open = ev.click_count() == 2;
                dag.update(cx, |dag, cx| dag.select(&id, open, cx)).ok();
            })
    }

    fn pill(&self, id: (&'static str, usize), rect: Rect) -> Stateful<Div> {
        let z = self.scene.zoom;
        self.placed(rect)
            .id(id)
            .occlude()
            .px(px(9. * z))
            .flex()
            .items_center()
            .gap(px(7. * z))
            .rounded(px(RADIUS_BADGE * z))
            .border_1()
            .border_color(COLOR_BORDER_STRONG)
            .bg(COLOR_SURFACE_PANEL)
            .hover(|s| s.bg(COLOR_SURFACE_HOVER))
            .cursor_pointer()
    }

    fn toggle(&self, group: &Group, rect: Rect) -> Stateful<Div> {
        let z = self.scene.zoom;
        let steps = &self.scene.graph.steps;
        let state = |s: State| group.rows.iter().filter(|r| steps[r.0].state == s).count();
        let (all, shown, working) = (group.rows.len(), group.chips.shown, state(State::Working));
        let text = match group.chips.side {
            Side::Beside if shown == all => t!(graph.less).to_owned(),
            Side::Beside => t!(graph.more, n = all - shown),
            _ if working > 0 => t!(graph.subagents_working, n = all, working = working),
            _ => t!(graph.subagents, n = all),
        };
        let (dag, id) = (self.dag.clone(), steps[group.agent].id.clone());
        let arrow = if shown == all { "chevron-up" } else { "chevron" };
        self.pill(("toggle", group.agent), rect)
            .when(group.chips.side != Side::Beside && working > 0, |d| {
                d.border_color(fade(COLOR_SEMANTIC_RUNNING, 0.5))
            })
            .child(small(z).flex_1().min_w_0().truncate().child(text))
            .child(glyph(arrow, 12. * z, COLOR_TEXT_MUTED))
            .on_click(move |_, window, cx| {
                dag.update(cx, |dag, cx| dag.unfold(&id, window, cx)).ok();
            })
    }

    fn label(&self, cable: &Cable) -> Option<Div> {
        if cable.label.is_empty() {
            return None;
        }
        let z = self.scene.zoom;
        let (x, y) = along(&cable.path, length(&cable.path) / 2.);
        let rect = Rect { x: x - LABEL_W / 2., y: y - 9., w: LABEL_W, h: 18. };
        let pill = small(z)
            .max_w_full()
            .px(px(6. * z))
            .truncate()
            .rounded_full()
            .bg(COLOR_SURFACE_ELEVATED)
            .child(cable.label.clone());
        Some(self.placed(rect).flex().items_center().justify_center().child(pill))
    }
}

fn small(z: f32) -> Div {
    div().flex_none().whitespace_nowrap().text_size(SMALL * z).text_color(COLOR_TEXT_MUTED)
}

fn diff(diff: DiffStat, z: f32) -> Div {
    small(z).flex().gap(px(4. * z)).when(diff.files > 0, |d| {
        d.child(div().text_color(COLOR_SEMANTIC_VERIFIED).child(format!("+{}", diff.added)))
            .child(div().text_color(COLOR_SEMANTIC_FAULT).child(format!("−{}", diff.removed)))
    })
}

fn draw(scene: &Scene, view: Option<Rect>, bounds: Bounds<Pixels>, window: &mut Window) {
    let z = scene.zoom;
    let at = |p: (f32, f32)| bounds.origin + point(px(p.0 * z), px(p.1 * z));
    let near = |c: &&Cable| view.is_none_or(|view| view.meets(&around_path(&c.path)));
    let cables: Vec<&Cable> = scene.cables.iter().filter(near).collect();
    let mut looks: Vec<_> = vec![];
    for cable in &cables {
        if !looks.contains(&cable.look) {
            looks.push(cable.look);
        }
    }
    for look in looks {
        let mut path = PathBuilder::stroke(px(look.width * z));
        if look.dashed {
            path = path.dash_array(&[px(4. * z), px(5. * z)]);
        }
        for cable in cables.iter().filter(|c| c.look == look) {
            path.move_to(at(cable.path[0]));
            cable.path[1..].iter().for_each(|p| path.line_to(at(*p)));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, look.color);
        }
    }
    for cable in cables.iter().filter(|c| c.back) {
        let end = cable.path[cable.path.len() - 1];
        let near = along(&cable.path, length(&cable.path) - 8.);
        let (dx, dy) = ((end.0 - near.0) * 0.55, (end.1 - near.1) * 0.55);
        let mut head = PathBuilder::fill();
        head.move_to(at(end));
        head.line_to(at((near.0 - dy, near.1 + dx)));
        head.line_to(at((near.0 + dy, near.1 - dx)));
        head.close();
        if let Ok(head) = head.build() {
            window.paint_path(head, cable.look.color);
        }
    }
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let scene = self.scene.clone();
        let z = scene.zoom;
        let view = seen(&self.scroll, z);
        let near = |rect: &Rect| view.is_none_or(|view| view.meets(rect));
        let cards =
            scene.cards.iter().filter(|c| near(&c.1)).map(|&(ix, rect)| self.card(ix, rect));
        let mut chips = vec![];
        for group in scene.groups.iter().filter(|g| near(&g.chips.rect)) {
            if group.chips.side == Side::Over {
                let back = self.placed(group.chips.rect.grown(6.)).occlude();
                chips.push(
                    back.id(("list", group.agent))
                        .rounded(px(RADIUS_NODE_CARD * z))
                        .border_1()
                        .border_color(COLOR_BORDER_STRONG)
                        .bg(COLOR_SURFACE_CHROME)
                        .shadow_lg(),
                );
            }
            for &(ix, rect) in &group.shown {
                chips.push(self.chip(ix, rect));
            }
            chips.extend(group.toggle.map(|rect| self.toggle(group, rect)));
        }
        let cables = scene.clone();
        div()
            .relative()
            .size_full()
            .font_family(sans())
            .text_size(TEXT * z)
            .line_height(LINE * z)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| draw(&cables, view, bounds, window),
                )
                .absolute()
                .size_full(),
            )
            .children(scene.cables.iter().filter_map(|c| self.label(c)))
            .children(cards)
            .children(chips)
    }
}
