use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, Div, Entity, FontWeight, MouseButton,
    MouseDownEvent, PathBuilder, Pixels, ScrollHandle, SharedString, Stateful, WeakEntity, Window,
    canvas, div, point, prelude::*,
};
use stardust_core::{DiffStat, NodeId};
use stardust_texts::t;

use super::{CHIP_PAD, Cable, Dag, Group, LABEL_W, LIST_PAD, STATE, Scene, seen, state_color};
use crate::{
    graph::{Asks, Mark, State, Step},
    layout::{CARD_H, Side},
    model::{Approval, Model, NodeKey, Tab},
    route::{Rect, along, around_path, length},
    text,
    theme::*,
    ui::{
        act,
        answer::Answers,
        changes::{ChangesPanel, approve_button},
        widgets::*,
    },
};

const ROOMY: usize = 18;

pub struct Asking {
    pub model: Entity<Model>,
    pub answers: Answers,
    pub changes: Entity<ChangesPanel>,
}

pub struct Board {
    dag: WeakEntity<Dag>,
    asking: Asking,
    scene: Rc<Scene>,
    scroll: ScrollHandle,
}

impl Board {
    pub fn new(
        dag: WeakEntity<Dag>,
        asking: Asking,
        scene: Rc<Scene>,
        scroll: ScrollHandle,
    ) -> Self {
        Self { dag, asking, scene, scroll }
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
            _ if step.folds => "".into(),
            _ if self.scene.graph.compact
                && step.state == State::Done
                && step.name.chars().count() > ROOMY =>
            {
                "".into()
            }
            _ if self.scene.graph.compact
                && matches!(step.state, State::Failed | State::Stopped | State::Waiting) =>
            {
                step.label.clone()
            }
            _ if step.state == State::Pending && step.waits => t!(graph.you).into(),
            _ if step.state == State::Pending => "".into(),
            Some(took) => text::so_far(took, step.is_going()).into(),
            None => "".into(),
        }
    }

    fn form(&self, step: &Step, cx: &mut App) -> Option<AnyElement> {
        let Some(Asks::Answer(_)) = step.asks.as_ref().filter(|_| self.scene.zoom >= 1.) else {
            return None;
        };
        let key = self.key(step, cx)?;
        let form = self.asking.answers.form(&key, &self.asking.model, cx)?;
        let form = div()
            .id("form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .cursor_default()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(form);
        Some(form.into_any_element())
    }

    fn key(&self, step: &Step, cx: &App) -> Option<NodeKey> {
        Some((self.asking.model.read(cx).active?, NodeId::try_from(&*step.id).ok()?))
    }

    fn choices(&self, step: &Step, cx: &App) -> Option<Div> {
        let (asks, z) = (step.asks.as_ref()?, self.scene.zoom);
        let model = self.asking.model.read(cx);
        let key = self.key(step, cx)?;
        let (wf, node) = (model.active_job()?, model.node(&key)?);
        let fit = |button: Stateful<Div>| {
            button.h(px(28. * z)).px(px(10. * z)).text_size(TEXT * z).line_height(LINE * z)
        };
        let open = |id, label, tab, reject: bool| {
            let (model, changes, key) =
                (self.asking.model.clone(), self.asking.changes.clone(), key.clone());
            let look = if reject { Look::Soft } else { Look::Solid(COLOR_SEMANTIC_CHECKPOINT) };
            fit(button(id, label, look, true)).on_click(move |_, _, cx| {
                if reject {
                    changes.update(cx, |changes, cx| changes.reject(key.clone(), cx));
                }
                act(&model, cx, |m| m.open_step(key.clone(), tab));
            })
        };
        let row = div()
            .flex()
            .self_end()
            .gap(px(8. * z))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(match (asks, model.approval(&key)) {
            (Asks::Answer(_), _) => row.child(open("reply", t!(job_view.answer), Tab::Talk, false)),
            (_, Approval::Ready { .. } | Approval::Sent) => {
                let short = Some(t!(review.approve_short));
                let approve =
                    approve_button(&self.asking.changes, &self.asking.model, wf, node, short, cx);
                row.child(open("reject", t!(review.reject_ask), Tab::Changes, true))
                    .child(fit(approve))
            }
            _ => row.child(open("review", t!(job_view.review), Tab::Changes, false)),
        })
    }

    fn card(&self, ix: usize, rect: Rect, cx: &mut App) -> Stateful<Div> {
        let step = &self.scene.graph.steps[ix];
        let z = self.scene.zoom;
        let s = |n: f32| px(n * z);
        let color = state_color(step.state);
        let selected = self.scene.selected == Some(ix);
        let pending = step.state == State::Pending;
        let open = rect.h > CARD_H;
        let form = self.form(step, cx);
        let choices = self.choices(step, cx).filter(|_| form.is_none());
        let asks = step.asks.is_some();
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
                    .child(match step.mark {
                        Mark::Icon(icon) => {
                            glyph(icon, 14. * z, fade(color, if pending { 0.6 } else { 1. }))
                                .into_any_element()
                        }
                        Mark::Logo(backend) => logo(backend, 14. * z),
                    })
                    .when(matches!(step.mark, Mark::Logo(_)), |d| {
                        d.relative()
                            .child(dot(color).size(s(8.)).absolute().right(s(-3.)).bottom(s(-3.)))
                    }),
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
            .child(
                small(z)
                    .font_features(even())
                    .when(self.scene.graph.compact && step.state == State::Failed, |d| {
                        d.text_color(color)
                    })
                    .child(self.time(step)),
            )
            .when(step.folds, |d| d.child(glyph("chevron", 12. * z, COLOR_TEXT_MUTED)));
        let both = !self.scene.graph.batches.is_empty();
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
                        _ if both => d.child(step.engine.clone()),
                        _ => d.text_color(color).child(step.label.clone()),
                    }
                }))
                .when(both, |d| d.child(small(z).text_color(color).child(step.label.clone())))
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
                .when(step.diff.files > 0, |d| d.child(diff(step.diff, z)))
        };
        self.placed(rect)
            .id(("card", ix))
            .rounded(s(RADIUS_NODE_CARD - 2.))
            .border_1()
            .border_color(border)
            .bg(match (selected, pending) {
                _ if asks => mix(COLOR_SURFACE_PANEL, color, if selected { 0.16 } else { 0.1 }),
                (true, _) => COLOR_SURFACE_ELEVATED,
                (_, true) => COLOR_SURFACE_CHROME,
                _ => COLOR_SURFACE_PANEL,
            })
            .when(lit, |d| d.shadow(vec![glow(26., 0.2)]))
            .when(!asks, |d| d.hover(|s| s.bg(COLOR_SURFACE_ELEVATED)))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                dag.update(cx, |dag, _| dag.grab(&id, ev.position, rect)).ok();
            })
            .child(
                div()
                    .size_full()
                    .px(s(10.))
                    .py(s(8.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .when(form.is_some(), |d| d.gap(s(6.)))
                    .child(title)
                    .when(open && form.is_none(), |d| {
                        d.child(
                            div()
                                .px(s(8.))
                                .py(s(3.))
                                .rounded(s(RADIUS_BADGE))
                                .bg(COLOR_SURFACE_VOID)
                                .truncate()
                                .when(both || step.state == State::Working, |d| {
                                    d.font_family(mono())
                                })
                                .text_size(SMALL * z)
                                .text_color(fade(COLOR_TEXT_PRIMARY, 0.8))
                                .when(both, |d| {
                                    let branch = glyph("branch", 11. * z, COLOR_TEXT_MUTED);
                                    d.flex().items_center().gap(s(6.)).child(branch)
                                })
                                .child(div().min_w_0().truncate().child(step.note.clone())),
                        )
                        .child(foot())
                    })
                    .children(form)
                    .children(choices),
            )
    }

    fn chip(&self, ix: usize, rect: Rect) -> Stateful<Div> {
        let step = &self.scene.graph.steps[ix];
        let z = self.scene.zoom;
        let color = state_color(step.state);
        let working = step.state == State::Working;
        let (dag, id) = (self.dag.clone(), step.id.clone());
        let border = if working { fade(color, 0.5) } else { COLOR_BORDER_STRONG };
        let dot = div().size(px(6. * z)).rounded_full().bg(color);
        self.pill(("chip", ix), rect)
            .border_color(border)
            .child(self.state().when(!working, |d| d.child(dot)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(SMALL * z)
                    .when(!working, |d| d.text_color(COLOR_TEXT_MUTED))
                    .child(step.name.clone()),
            )
            .child(small(z).font_features(even()).child(self.time(step)))
            .on_click(move |_, _, cx| {
                dag.update(cx, |dag, cx| dag.select(&id, cx)).ok();
            })
    }

    fn state(&self) -> Div {
        let side = px(STATE * self.scene.zoom);
        div().flex_none().size(side).flex().items_center().justify_center()
    }

    fn pill(&self, id: (&'static str, usize), rect: Rect) -> Stateful<Div> {
        let z = self.scene.zoom;
        self.placed(rect)
            .id(id)
            .occlude()
            .px(px(CHIP_PAD * z))
            .flex()
            .items_center()
            .gap(px(6. * z))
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
        let ((all, working), shown) = (group.count, group.chips.shown);
        let branches = group.chips.branches();
        let text = match branches {
            true if shown == all => t!(graph.less).to_owned(),
            true => t!(graph.more, n = all - shown),
            false if working > 0 => t!(graph.subagents_working, n = all, working = working),
            false => t!(graph.subagents, n = all),
        };
        let (dag, id) = (self.dag.clone(), steps[group.agent].id.clone());
        let arrow = if shown == all { "chevron-up" } else { "chevron" };
        self.pill(("toggle", group.agent), rect)
            .when(!branches && working > 0, |d| d.border_color(fade(COLOR_SEMANTIC_RUNNING, 0.5)))
            .child(self.state())
            .child(small(z).flex_1().min_w_0().truncate().child(text))
            .child(glyph(arrow, 12. * z, COLOR_TEXT_MUTED))
            .on_click(move |_, window, cx| {
                dag.update(cx, |dag, cx| dag.unfold(&id, window, cx)).ok();
            })
    }

    fn label(&self, cable: &Cable) -> Option<Div> {
        let (z, rect) = (self.scene.zoom, self.scene.tag(cable, LABEL_W)?);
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
    let part = |color, text: String| div().text_color(color).child(text);
    small(z)
        .flex()
        .gap(px(4. * z))
        .child(part(COLOR_SEMANTIC_VERIFIED, format!("+{}", diff.added)))
        .child(part(COLOR_SEMANTIC_FAULT, format!("−{}", diff.removed)))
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scene = self.scene.clone();
        let z = scene.zoom;
        let view = seen(&self.scroll, z);
        let near = |rect: &Rect| view.is_none_or(|view| view.meets(rect));
        let cards = scene.cards.iter().filter(|c| near(&c.1));
        let cards: Vec<_> = cards.map(|&(ix, rect)| self.card(ix, rect, cx)).collect();
        let mut chips = vec![];
        for group in scene.groups.iter().filter(|g| near(&g.chips.rect)) {
            if group.chips.side == Side::Over {
                let back = self.placed(group.chips.rect.grown(LIST_PAD)).occlude();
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
        let titles = scene.titles.iter().map(|(rect, title)| {
            let title = small(z).font_features(even()).child(title.clone());
            self.placed(*rect).flex().justify_center().child(title)
        });
        let joints = scene.joints.iter().map(|(rect, color)| {
            let dot = self.placed(*rect).rounded_full().border_1();
            dot.border_color(*color).bg(COLOR_SURFACE_CHROME)
        });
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
            .children(titles)
            .children(joints)
            .children(cards)
            .children(chips)
    }
}
