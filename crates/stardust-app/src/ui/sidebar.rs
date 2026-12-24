//! Navegación: Inicio, Trabajo, una sesión nueva, las sesiones y los jobs.

use gpui::{Context, Div, Entity, FontWeight, Rgba, Stateful, Window, div, prelude::*, px};
use stardust_core::{Session, Workflow};

use super::{NewSession, ShowHome, ShowWork, act, watch, widgets::*};
use crate::{
    model::{Changes, Model, View},
    theme::*,
};

/// Terminados que se listan; el resto está en Trabajo y en la paleta.
const MAX_DONE: usize = 12;

pub struct Sidebar {
    model: Entity<Model>,
}

fn row(id: impl Into<gpui::ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(px(30.))
        .flex_none()
        .px_2()
        .flex()
        .items_center()
        .gap_2p5()
        .rounded(px(RADIUS_BADGE))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .when(active, |d| d.bg(COLOR_SURFACE_HOVER))
        .hover(|s| s.bg(COLOR_SURFACE_HOVER))
        .cursor_pointer()
}

fn shortcut(keys: &'static str) -> Div {
    div().flex_none().text_color(COLOR_SYNTAX_COMMENT).child(keys)
}

fn section(name: &'static str) -> Div {
    div().flex_none().flex().flex_col().gap_0p5().child(
        div().px_2().text_color(COLOR_SYNTAX_COMMENT).font_weight(FontWeight::SEMIBOLD).child(name),
    )
}

impl Sidebar {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::WORKFLOWS | Changes::SESSIONS | Changes::VIEW, cx);
        Self { model }
    }

    fn session(&self, session: &Session, active: bool) -> Stateful<Div> {
        let (model, id) = (self.model.clone(), session.id);
        row(("session", id.0), active)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_session(id)))
            .child(dot(session_look(session).1))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
                    .child(session.title.clone()),
            )
    }

    fn job(&self, wf: &Workflow, color: Rgba, active: bool) -> Stateful<Div> {
        let (model, id) = (self.model.clone(), wf.id);
        row(("job", id.0), active)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_workflow(id)))
            .child(dot(color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
                    .child(wf.spec.name.clone()),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let sessions: Vec<_> = model
            .sessions
            .iter()
            .rev()
            .map(|s| self.session(s, model.view == View::Session(s.id)))
            .collect();
        let open = matches!(model.view, View::Job(_) | View::Graph);
        let active = |wf: &Workflow| open && model.active == Some(wf.id);
        let groups = model.groups();
        let needs = groups.needs.iter().map(|(w, _)| (*w, workflow_color(w))).collect();
        let running = groups.running.iter().map(|w| (*w, workflow_color(w))).collect();
        let done = groups.done.iter().take(MAX_DONE);
        let done = done.map(|w| (*w, COLOR_SEMANTIC_VERIFIED)).collect();
        let sections: [(&str, Vec<(&Workflow, Rgba)>); 3] =
            [("Te necesita", needs), ("En marcha", running), ("Terminados", done)];
        let sections = sections.into_iter().filter(|(_, jobs)| !jobs.is_empty());
        div()
            .size_full()
            .p_2()
            .flex()
            .flex_col()
            .gap_4()
            .bg(COLOR_SURFACE_CHROME)
            .border_r_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        row("home", model.view == View::Home)
                            .justify_between()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Inicio"))
                            .child(shortcut("Ctrl H"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ShowHome), cx)
                            }),
                    )
                    .child(
                        row("work", model.view == View::Work)
                            .justify_between()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Trabajo"))
                            .child(shortcut("Ctrl T"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ShowWork), cx)
                            }),
                    )
                    .child(
                        row("new", model.view == View::NewSession)
                            .justify_between()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("+ Nueva sesión"))
                            .child(shortcut("Ctrl N"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewSession), cx)
                            }),
                    ),
            )
            .child(
                div()
                    .id("jobs")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .when(!sessions.is_empty(), |d| d.child(section("Sesiones").children(sessions)))
                    .children(sections.map(|(name, jobs)| {
                        section(name).children(
                            jobs.into_iter().map(|(wf, color)| self.job(wf, color, active(wf))),
                        )
                    })),
            )
    }
}
