//! Las fases de un job como grafo: nodos arrastrables unidos por cables.

use std::collections::HashMap;

use gpui::{
    Context, Div, Entity, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    Rgba, ScrollHandle, Stateful, Window, canvas, div, linear_color_stop, linear_gradient, point,
    prelude::*, px,
};
use stardust_core::{EdgeSpec, Node, NodeId, NodeStatus, Workflow};

use super::{act, phases::*, shell::center_width, watch, widgets::*};
use crate::{
    layout::{self, GAP_X, Layout, NODE_H, NODE_W},
    model::{Changes, Model, NodeKey, Tab},
    theme::*,
};

const ZOOM: std::ops::RangeInclusive<f32> = 0.5..=1.5;

pub struct Dag {
    model: Entity<Model>,
    /// Nodos movidos a mano, en coordenadas del lienzo. Solo en memoria.
    moved: HashMap<NodeKey, Point<Pixels>>,
    /// Nodo arrastrado y distancia del puntero a su origen, en píxeles de pantalla.
    drag: Option<(NodeKey, Point<Pixels>)>,
    /// `None` ajusta el lienzo al ancho disponible.
    zoom: Option<f32>,
    scroll: ScrollHandle,
}

/// Grosor y color de un cable según los nodos que une.
fn cable_look(from: &Node, to: &Node) -> (f32, Rgba) {
    match (from.status, to.status) {
        (NodeStatus::Failed, _) => (1.8, fade(COLOR_SEMANTIC_FAULT, 0.8)),
        (_, NodeStatus::Running) => (2., COLOR_SEMANTIC_RUNNING),
        (_, NodeStatus::Checkpoint) => (2., COLOR_SEMANTIC_CHECKPOINT),
        (NodeStatus::Verified, _) => (1.6, fade(COLOR_SEMANTIC_VERIFIED, 0.6)),
        _ => (1.4, COLOR_BORDER_STRONG),
    }
}

impl Dag {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::WORKFLOWS | Changes::VIEW | Changes::STATUS | Changes::CLOCK, cx);
        Self { model, moved: HashMap::new(), drag: None, zoom: None, scroll: ScrollHandle::new() }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = Some(zoom.clamp(*ZOOM.start(), *ZOOM.end()));
        cx.notify();
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, z: f32, cx: &mut Context<Self>) {
        let Some((key, grab)) = &self.drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.drag = None; // El botón se soltó fuera de la vista.
            return;
        }
        let at = (ev.position - *grab) / z;
        self.moved.insert(key.clone(), point(at.x.max(px(8.)), at.y.max(px(8.))));
        cx.notify();
    }

    fn positions(&self, wf: &Workflow, layout: &Layout) -> Vec<Point<Pixels>> {
        wf.nodes
            .iter()
            .zip(&layout.nodes)
            .map(|(node, &(x, y))| {
                let key = (wf.id, node.spec.id.clone());
                self.moved.get(&key).copied().unwrap_or(point(px(x), px(y)))
            })
            .collect()
    }

    fn node(
        &self,
        wf: &Workflow,
        node: &Node,
        (at, z): (Point<Pixels>, f32),
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let s = |n: f32| px(n * z);
        let color = node_color(node);
        let key = (wf.id, node.spec.id.clone());
        let origin = at * z;
        let port = |x: f32| {
            div()
                .absolute()
                .left(s(x))
                .top(s(NODE_H / 2. - 5.))
                .size(s(10.))
                .rounded_full()
                .border_2()
                .border_color(color)
                .bg(COLOR_SURFACE_VOID)
        };
        let has = |f: fn(&EdgeSpec) -> &NodeId| wf.spec.edges.iter().any(|e| *f(e) == node.spec.id);
        div()
            .id(node.spec.id.as_str().to_owned())
            .absolute()
            .left(origin.x)
            .top(origin.y)
            .w(s(NODE_W))
            .h(s(NODE_H))
            .rounded(s(RADIUS_NODE_CARD))
            .border_1()
            .border_color(if selected { color } else { fade(color, 0.45) })
            .bg(if selected { COLOR_SURFACE_ELEVATED } else { COLOR_SURFACE_PANEL })
            .hover(|s| s.border_color(color))
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.drag = Some((key.clone(), ev.position - origin));
                    let open = ev.click_count == 2;
                    act(&this.model, cx, |m| match open {
                        true => m.open_node(key.clone(), Tab::Summary),
                        false => m.select(key.clone()),
                    });
                }),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(s(RADIUS_NODE_CARD))
                    .right(s(RADIUS_NODE_CARD))
                    .h(px(2.))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(color, 0.),
                        linear_color_stop(fade(color, 0.), 0.85),
                    )),
            )
            .when(has(|e| &e.to), |d| d.child(port(-6.)))
            .when(has(|e| &e.from), |d| d.child(port(NODE_W - 6.)))
            .child(
                div()
                    .size_full()
                    .p(s(12.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(s(8.))
                            .child(
                                div()
                                    .size(s(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(s(RADIUS_PANEL_CONTROL))
                                    .border_1()
                                    .border_color(fade(color, 0.4))
                                    .bg(COLOR_SURFACE_ELEVATED)
                                    .child(icon(node.spec.role, color, 16. * z)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(node.spec.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(mono())
                                            .text_color(COLOR_TEXT_MUTED)
                                            .child(node.spec.id.to_string()),
                                    ),
                            )
                            .child(badge(node_label(node), color)),
                    )
                    .child(
                        div()
                            .px(s(8.))
                            .py(s(1.))
                            .rounded(s(RADIUS_BADGE))
                            .border_1()
                            .border_color(COLOR_BORDER_SUBTLE)
                            .bg(COLOR_SURFACE_VOID)
                            .truncate()
                            .font_family(mono())
                            .text_color(COLOR_TEXT_MUTED)
                            .child(activity(node)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .font_family(mono())
                            .text_color(COLOR_TEXT_MUTED)
                            .child(match node.attempt {
                                0 => "sin iniciar".into(),
                                n => format!("intento {n}"),
                            })
                            .child(diff_stat(node))
                            .child(node_elapsed(node)),
                    ),
            )
    }
}

impl Render for Dag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.clone();
        let model = model.read(cx);
        let Some(wf) = model.active_workflow().cloned() else {
            return placeholder("Elige un job para ver su grafo.").into_any_element();
        };
        let selected = model.selected.clone();
        let layout = layout::layout(wf.nodes.iter().map(|n| &n.spec.id), &wf.spec.edges);
        let z = self.zoom.unwrap_or_else(|| (center_width(window) / layout.width).clamp(0.7, 1.));
        let positions = self.positions(&wf, &layout);
        let index = |id: &NodeId| wf.nodes.iter().position(|n| n.spec.id == *id);

        let mut cables = vec![];
        let mut labels = vec![];
        for edge in &wf.spec.edges {
            let (Some(a), Some(b)) = (index(&edge.from), index(&edge.to)) else { continue };
            let from = (positions[a] + point(px(NODE_W), px(NODE_H / 2.))) * z;
            let to = (positions[b] + point(px(0.), px(NODE_H / 2.))) * z;
            let look = cable_look(&wf.nodes[a], &wf.nodes[b]);
            cables.push((from, to, look));
            if !edge.label.is_empty() {
                let (w, h) = ((GAP_X - 8.) * z, 18. * z);
                labels.push(
                    div()
                        .absolute()
                        .left((from.x + to.x) / 2. - px(w / 2.))
                        .top((from.y + to.y) / 2. - px(h / 2.))
                        .w(px(w))
                        .h(px(h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .max_w_full()
                                .px(px(6. * z))
                                .truncate()
                                .rounded_full()
                                .border_1()
                                .border_color(fade(look.1, 0.5))
                                .bg(COLOR_SURFACE_PANEL)
                                .font_family(mono())
                                .text_color(COLOR_TEXT_MUTED)
                                .child(edge.label.clone()),
                        ),
                );
            }
        }
        // El lienzo crece si se arrastra un nodo más allá del borde.
        let extent = |get: fn(&Point<Pixels>) -> Pixels, size: f32, least: f32| {
            let far = positions.iter().map(|p| f32::from(get(p)) + size + 16.);
            px(far.fold(least, f32::max) * z)
        };
        let (width, height) =
            (extent(|p| p.x, NODE_W, layout.width), extent(|p| p.y, NODE_H, layout.height));
        let nodes: Vec<_> = wf
            .nodes
            .iter()
            .zip(&positions)
            .map(|(node, &at)| {
                let selected =
                    selected.as_ref().is_some_and(|(w, n)| *w == wf.id && *n == node.spec.id);
                self.node(&wf, node, (at, z), selected, cx)
            })
            .collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_mouse_move(cx.listener(move |this, ev, _, cx| this.on_move(ev, z, cx)))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
                    .child(
                        div()
                            .id("stage")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            // Interlineado y letra siguen al zoom.
                            .text_size(TEXT * z)
                            .line_height(px(18. * z))
                            .child(
                                div()
                                    .relative()
                                    .w(width)
                                    .h(height)
                                    .child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, _, window, _| {
                                                for (from, to, (w, color)) in cables {
                                                    cable(bounds, from, to, (w * z, color), window);
                                                }
                                            },
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .children(labels)
                                    .children(nodes),
                            ),
                    )
                    .child(self.zoom_controls(z, cx)),
            )
            .into_any_element()
    }
}

impl Dag {
    fn zoom_controls(&self, z: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .absolute()
            .left_3()
            .bottom_3()
            .occlude()
            .p_1()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .border_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .bg(COLOR_SURFACE_ELEVATED)
            .child(
                button("zoom-out", "−", Look::Ghost, z > *ZOOM.start())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_zoom(z - 0.1, cx))),
            )
            .child(
                div()
                    .w(px(42.))
                    .text_center()
                    .font_family(mono())
                    .text_color(COLOR_TEXT_MUTED)
                    .child(format!("{:.0}%", z * 100.)),
            )
            .child(
                button("zoom-in", "+", Look::Ghost, z < *ZOOM.end())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_zoom(z + 0.1, cx))),
            )
            .child(button("reset", "Restablecer", Look::Ghost, true).on_click(cx.listener(
                |this, _, _, cx| {
                    let active = this.model.read(cx).active;
                    this.moved.retain(|(wf, _), _| Some(*wf) != active);
                    this.zoom = None;
                    this.scroll.set_offset(Point::default());
                    cx.notify();
                },
            )))
            .child(muted().px_2().child("Doble clic en una fase para abrirla"))
    }
}
