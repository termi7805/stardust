//! Navegación: Home, una sesión nueva, Trabajo, los proyectos con sus sesiones y lo demás.

use gpui::{Action, Context, Div, Entity, FontWeight, Rgba, Stateful, Window, div, prelude::*, px};
use stardust_core::{Project, Session, Workflow};

use super::{NewProject, NewSession, ShowHome, ShowSettings, ShowWork, act, watch, widgets::*};
use crate::{
    model::{Changes, Model, View},
    theme::*,
};

/// Terminados que se listan; el resto está en Trabajo y en la paleta.
const MAX_DONE: usize = 12;

pub struct Sidebar {
    model: Entity<Model>,
}

fn section(name: &'static str) -> Div {
    div().flex_none().flex().flex_col().gap_0p5().child(
        div()
            .px_2p5()
            .pb_1()
            .text_size(SMALL)
            .text_color(COLOR_SYNTAX_COMMENT)
            .font_weight(FontWeight::MEDIUM)
            .child(name),
    )
}

/// Entrada fija: su icono, su nombre y su atajo.
fn place(
    (id, name): (&'static str, &'static str),
    label: &'static str,
    shortcut: &'static str,
    active: bool,
    action: impl Action,
) -> Stateful<Div> {
    let color = if active { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
    row(id, active)
        .aria_label(label)
        .child(glyph(name, 16., color))
        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
        .child(keys(shortcut))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

impl Sidebar {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(
            &model,
            Changes::WORKFLOWS | Changes::PROJECTS | Changes::SESSIONS | Changes::VIEW,
            cx,
        );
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
                    .flex_1()
                    .child(session.title.clone()),
            )
            .child(logo(session.engine.backend, 13.))
    }

    /// El proyecto y, debajo, sus sesiones.
    fn project(&self, project: &Project, model: &Model) -> Div {
        let (target, id) = (self.model.clone(), project.id);
        let active = model.view == View::Project(id);
        let color = if active { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let sessions =
            model.sessions_of(Some(id)).map(|s| self.session(s, model.view == View::Session(s.id)));
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                row(("project", id.0), active)
                    .on_click(move |_, _, cx| act(&target, cx, |m| m.show(View::Project(id))))
                    .child(glyph("folder", 16., color))
                    .child(div().min_w_0().truncate().child(project.name.clone())),
            )
            .children(sessions.map(|s| s.ml(px(18.))))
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
            .sessions_of(None)
            .map(|s| self.session(s, model.view == View::Session(s.id)))
            .collect();
        let projects: Vec<_> = model.projects.iter().map(|p| self.project(p, model)).collect();
        let add = icon_button("new-project", "plus", "Nuevo proyecto", Look::Ghost, true)
            .size(px(24.))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx));
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .pr_1()
            .child(section("Proyectos"))
            .child(add);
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
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(place(
                        ("home", "home"),
                        "Home",
                        "Ctrl H",
                        model.view == View::Home,
                        ShowHome,
                    ))
                    .child(place(
                        ("new", "plus"),
                        "Nueva sesión",
                        "Ctrl N",
                        model.view == View::NewSession,
                        NewSession,
                    ))
                    .child(place(
                        ("work", "work"),
                        "Trabajo",
                        "Ctrl T",
                        model.view == View::Work,
                        ShowWork,
                    )),
            )
            .child(
                div()
                    .id("jobs")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(div().flex().flex_col().gap_0p5().child(title).children(projects))
                    .when(!sessions.is_empty(), |d| d.child(section("Sesiones").children(sessions)))
                    .children(sections.map(|(name, jobs)| {
                        section(name).children(
                            jobs.into_iter().map(|(wf, color)| self.job(wf, color, active(wf))),
                        )
                    })),
            )
            .child(div().flex_none().child(place(
                ("settings", "settings"),
                "Ajustes",
                "Ctrl ,",
                model.view == View::Settings,
                ShowSettings,
            )))
    }
}
