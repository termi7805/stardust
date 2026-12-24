//! Paleta de órdenes (Ctrl K).

use std::ops::Range;

use gpui::{
    Action, Context, Entity, EventEmitter, Focusable, ScrollStrategy, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use stardust_core::{ProjectId, SessionId, WorkflowId};

use super::{
    Confirm, NewProject, NewSession, SelectDown, SelectUp, ShowGraph, ShowHome, ShowSettings,
    ShowWork, ToggleEvents, act,
    input::{Changed, TextInput},
    widgets::*,
};
use crate::{
    fuzzy,
    model::{Model, NodeKey, Tab, View},
    theme::*,
};

const ITEM_H: f32 = 36.;

/// Ya se ha elegido algo. Lleva la acción que debe lanzar la ventana, si no es del modelo.
pub struct Picked(pub Option<Box<dyn Action>>);

enum Target {
    Action(Box<dyn Action>),
    ToggleRunning,
    Project(ProjectId),
    Session(SessionId),
    Workflow(WorkflowId),
    Node(NodeKey),
}

struct Item {
    label: String,
    hint: &'static str,
    /// Las acciones llevan icono; lo demás, un punto con su estado.
    icon: Option<&'static str>,
    color: gpui::Rgba,
    target: Target,
}

pub struct Palette {
    model: Entity<Model>,
    query: Entity<TextInput>,
    /// Foto del estado al abrirla: que la lista no baile mientras se elige.
    items: Vec<Item>,
    matches: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<Picked> for Palette {}

impl Palette {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx
            .new(|cx| TextInput::new("Buscar un proyecto, una sesión o una acción…", 1, cx).bare());
        window.focus(&query.focus_handle(cx), cx);
        cx.subscribe(&query, |this, _, _: &Changed, cx| this.filter(cx)).detach();
        let items = items(model.read(cx));
        let matches = (0..items.len()).collect();
        let scroll = UniformListScrollHandle::new();
        Self { model, query, items, matches, selected: 0, scroll }
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text();
        self.matches = fuzzy::filter(query, self.items.iter().map(|i| i.label.as_str()));
        self.select(0, cx);
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            let ix = (self.selected as isize + by).rem_euclid(self.matches.len() as isize);
            self.select(ix as usize, cx);
        }
    }

    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(&item) = self.matches.get(ix) else { return };
        let mut action = None;
        match &self.items[item].target {
            Target::Action(a) => action = Some(a.boxed_clone()),
            Target::ToggleRunning => act(&self.model, cx, Model::toggle_running),
            Target::Project(id) => act(&self.model, cx, |m| m.show(View::Project(*id))),
            Target::Session(id) => act(&self.model, cx, |m| m.open_session(*id)),
            Target::Workflow(id) => act(&self.model, cx, |m| m.open_workflow(*id)),
            Target::Node(key) => act(&self.model, cx, |m| m.open_node(key.clone(), Tab::Summary)),
        }
        cx.emit(Picked(action));
    }
}

fn items(model: &Model) -> Vec<Item> {
    let action = |icon, label: &str, hint, action: Box<dyn Action>| Item {
        label: label.into(),
        hint,
        icon: Some(icon),
        color: COLOR_TEXT_MUTED,
        target: Target::Action(action),
    };
    let running = model.system.is_some_and(|s| s.running);
    let mut items = vec![
        action("plus", "Nueva sesión", "Ctrl N", Box::new(NewSession)),
        action("folder", "Nuevo proyecto", "", Box::new(NewProject)),
        action("home", "Ir a Home", "Ctrl H", Box::new(ShowHome)),
        action("work", "Ir a Trabajo", "Ctrl T", Box::new(ShowWork)),
        action("settings", "Ajustes", "Ctrl ,", Box::new(ShowSettings)),
        action("activity", "Mostrar u ocultar los eventos", "Ctrl J", Box::new(ToggleEvents)),
    ];
    if model.active.is_some() {
        items.push(action("graph", "Ver el grafo del job", "Ctrl G", Box::new(ShowGraph)));
    }
    if model.online() {
        let label = if running { "Poner en pausa" } else { "Reanudar" };
        items.push(Item {
            label: label.into(),
            hint: "",
            icon: Some(if running { "pause" } else { "play" }),
            color: COLOR_TEXT_MUTED,
            target: Target::ToggleRunning,
        });
    }
    items.extend(model.projects.iter().map(|p| Item {
        label: p.name.clone(),
        hint: "Proyecto",
        icon: Some("folder"),
        color: COLOR_ACCENT_CERENKOV,
        target: Target::Project(p.id),
    }));
    items.extend(model.sessions.iter().map(|s| Item {
        label: s.title.clone(),
        hint: "Sesión",
        icon: None,
        color: session_look(s).1,
        target: Target::Session(s.id),
    }));
    items.extend(model.workflows.iter().map(|w| Item {
        label: w.spec.name.clone(),
        hint: "Job",
        icon: None,
        color: workflow_color(w),
        target: Target::Workflow(w.id),
    }));
    items.extend(model.workflows.iter().flat_map(|w| {
        w.nodes.iter().map(|n| Item {
            label: format!("{} › {}", w.spec.name, n.spec.name),
            hint: node_label(n),
            icon: None,
            color: node_color(n),
            target: Target::Node((w.id, n.spec.id.clone())),
        })
    }));
    items
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "items",
            self.matches.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|ix| {
                        let item = &this.items[this.matches[ix]];
                        div()
                            .id(ix)
                            .h(px(ITEM_H))
                            .w_full()
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded(px(RADIUS_PANEL_CONTROL))
                            .cursor_pointer()
                            .when(ix == this.selected, |d| d.bg(veil(0.09)))
                            .when(ix != this.selected, |d| d.hover(|s| s.bg(veil(0.05))))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                            .child(div().w(px(16.)).flex_none().flex().justify_center().child(
                                match item.icon {
                                    Some(name) => glyph(name, 16., item.color).into_any_element(),
                                    None => dot(item.color).into_any_element(),
                                },
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(item.label.clone()))
                            .child(keys(item.hint))
                    })
                    .collect()
            }),
        );
        let height = (self.matches.len().clamp(1, 10) as f32) * ITEM_H;
        floating()
            .key_context("Palette")
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.pick(this.selected, cx)))
            .w(px(620.))
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .h(px(44.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(px(15.))
                    .child(glyph("search", 17., COLOR_TEXT_MUTED))
                    .child(self.query.clone()),
            )
            .child(div().h(px(height)).map(|d| {
                if self.matches.is_empty() {
                    d.child(placeholder("Nada coincide."))
                } else {
                    d.child(list.track_scroll(&self.scroll).size_full())
                }
            }))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(SMALL)
                    .text_color(COLOR_SYNTAX_COMMENT)
                    .child("↑ ↓ para moverte · Intro para elegir · Esc para cerrar"),
            )
    }
}
