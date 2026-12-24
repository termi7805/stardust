//! El punto de partida dentro de la app: empezar una sesión o entrar en un proyecto.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, Stateful, Window, div, prelude::*, px, svg,
};

use super::{NewProject, NewSession, act, watch, welcome::sky, widgets::*};
use crate::{
    model::{Changes, Model, View},
    theme::*,
};
use stardust_core::Project;

const CARD_W: f32 = 244.;
const GAP: f32 = 12.;

pub struct Home {
    model: Entity<Model>,
}

impl Home {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::PROJECTS | Changes::SESSIONS, cx);
        Self { model }
    }

    fn project(&self, project: &Project, open: usize) -> AnyElement {
        let (model, id) = (self.model.clone(), project.id);
        let sessions = match open {
            0 => None,
            1 => Some("1 sesión".to_owned()),
            n => Some(format!("{n} sesiones")),
        };
        tile(("project", id.0))
            .bg(COLOR_SURFACE_PANEL)
            .border_color(COLOR_BORDER_SUBTLE)
            .aria_label(project.name.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(glyph("folder", 16., COLOR_ACCENT_CERENKOV))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(project.name.clone()),
                    )
                    .children(sessions.map(|s| muted().flex_none().text_size(SMALL).child(s))),
            )
            .child(muted().truncate().text_size(SMALL).child(short_path(&project.repo)))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.show(View::Project(id))))
            .into_any_element()
    }
}

fn tile(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .w(px(CARD_W))
        .h(px(76.))
        .px_4()
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
        .cursor_pointer()
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let project = |p| self.project(p, model.sessions_of(Some(p.id)).count());
        let mut tiles: Vec<_> = model.projects.iter().map(project).collect();
        let none = tiles.is_empty();
        tiles.push(
            tile("add")
                .items_center()
                .border_dashed()
                .border_color(COLOR_BORDER_STRONG)
                .text_color(COLOR_TEXT_MUTED)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(glyph("plus", 15., COLOR_TEXT_MUTED))
                        .child("Nuevo proyecto"),
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx))
                .into_any_element(),
        );
        let start = button("start", "", Look::Solid(COLOR_ACCENT_CERENKOV), true)
            .h(px(38.))
            .px_4()
            .aria_label("Nueva sesión")
            .child(glyph("plus", 16., COLOR_TEXT_ON_ACCENT))
            .child("Nueva sesión")
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx));
        div().relative().size_full().overflow_hidden().children(sky()).child(
            div().id("home").size_full().overflow_y_scroll().child(
                div()
                    .min_h_full()
                    .py_8()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(svg().path("dust").size(px(44.)).text_color(COLOR_ACCENT_CERENKOV))
                    .child(
                        div()
                            .mt_4()
                            .mb_6()
                            .text_size(px(26.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("¿Qué construimos hoy?"),
                    )
                    .child(start)
                    .child(
                        div()
                            .mt_12()
                            .w(px(CARD_W * 3. + GAP * 2.))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(!none, |d| d.child(heading("Proyectos")))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .when(none, |d| d.justify_center())
                                    .gap(px(GAP))
                                    .children(tiles),
                            ),
                    ),
            ),
        )
    }
}
