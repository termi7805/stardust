//! Un proyecto: su página con sus sesiones, y los formularios para crearlo o cambiarle el nombre.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Stateful, Window, div, prelude::*, px,
};
use stardust_core::{Project, ProjectId, Session, SessionStatus};

use super::{
    Confirm, NewSession, act,
    clone_form::{CloneForm, column, field},
    input::TextInput,
    session_start::{expand_home, repo_error},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Create, Model, View},
    text,
    theme::*,
};

pub struct ProjectView {
    model: Entity<Model>,
    /// De dónde sale el que se está creando: de GitHub o de una carpeta.
    from_github: bool,
    clone: Entity<CloneForm>,
    /// Carpeta y nombre del que se está creando.
    path: Entity<TextInput>,
    name: Entity<TextInput>,
    /// El nombre nuevo del que se está cambiando.
    renaming: Option<(ProjectId, Entity<TextInput>)>,
    error: Option<String>,
}

impl ProjectView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::PROJECTS | Changes::SESSIONS | Changes::VIEW | Changes::STATUS;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if !changes.intersects(Changes::PROJECTS) {
                return;
            }
            let creating = model.read(cx).creating.clone();
            match creating {
                Create::Created => {
                    for input in [&this.path, &this.name] {
                        input.update(cx, |input, cx| input.set_text("", cx));
                    }
                    this.clone.update(cx, |clone, cx| clone.clear(cx));
                    act(&model, cx, |m| m.creating = Create::Idle);
                }
                Create::Failed(e) => {
                    if this.from_github {
                        this.clone.update(cx, |clone, _| clone.error = Some(e));
                    } else {
                        this.error = Some(e);
                    }
                    act(&model, cx, |m| m.creating = Create::Idle);
                }
                Create::Idle | Create::Sending => {}
            }
        })
        .detach();
        Self {
            from_github: false,
            clone: cx.new(|cx| CloneForm::new(model.clone(), cx)),
            model,
            path: cx.new(|cx| TextInput::new("~/proyectos/mi-repo", 1, cx)),
            name: cx.new(|cx| TextInput::new("Si lo dejas vacío, el de la carpeta", 1, cx)),
            renaming: None,
            error: None,
        }
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let field = match self.from_github {
            true => self.clone.focus_handle(cx),
            false => self.path.focus_handle(cx),
        };
        window.focus(&field, cx);
        cx.notify();
    }

    fn choose(&mut self, from_github: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Lo que se está creando sigue a la vista hasta que acabe.
        if self.model.read(cx).creating != Create::Sending {
            self.from_github = from_github;
            self.focus(window, cx);
        }
    }

    fn sources(&self, cx: &mut Context<Self>) -> Div {
        let enabled = self.model.read(cx).creating != Create::Sending;
        let source = |id, icon, label: &'static str, from_github: bool| {
            let active = self.from_github == from_github;
            let color = if active { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED };
            button(id, "", Look::Ghost, enabled || active)
                .aria_label(label)
                .flex_1()
                .when(active, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
                .child(glyph(icon, 15., color))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose(from_github, window, cx);
                }))
        };
        div()
            .w_full()
            .mb_2()
            .p_1()
            .flex()
            .gap_1()
            .rounded(px(RADIUS_NODE_CARD))
            .bg(veil(0.05))
            .child(source("from-folder", "folder", "Carpeta de este equipo", false))
            .child(source("from-github", "globe", "Clonar de GitHub", true))
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let (path, name) = (self.path.read(cx).text().trim(), self.name.read(cx).text().trim());
        let model = self.model.read(cx);
        if path.is_empty() || !model.online() || model.creating == Create::Sending {
            return;
        }
        let repo = expand_home(path);
        self.error = repo_error(&repo).map(Into::into);
        if self.error.is_none() {
            let folder = repo.file_name().unwrap_or_default().to_string_lossy();
            let name = if name.is_empty() { folder.into_owned() } else { name.to_owned() };
            act(&self.model, cx, |m| m.create_project(name, repo));
        }
        cx.notify();
    }

    fn rename(&mut self, project: &Project, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Nombre del proyecto", 1, cx));
        input.update(cx, |input, cx| input.set_text(project.name.clone(), cx));
        window.focus(&input.focus_handle(cx), cx);
        self.renaming = Some((project.id, input));
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.model.read(cx).view == View::NewProject {
            return self.create(cx);
        }
        if let Some((id, input)) = self.renaming.take() {
            let name = input.read(cx).text().trim().to_owned();
            if !name.is_empty() {
                act(&self.model, cx, |m| m.rename_project(id, name));
            }
            cx.notify();
        }
    }

    fn folder(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let sending = model.creating == Create::Sending;
        let ready = model.online() && !sending && !self.path.read(cx).text().trim().is_empty();
        let label = if sending { "Creando…" } else { "Crear proyecto" };
        column()
            .child(field("Carpeta del repositorio", &self.path))
            .child(field("Nombre", &self.name))
            .children(self.error.as_deref().map(fault))
            .child(
                div().flex().justify_end().child(
                    button("create", label, Look::Solid(COLOR_ACCENT_CERENKOV), ready)
                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                ),
            )
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let fields = match self.from_github {
            true => self.clone.clone().into_any_element(),
            false => self.folder(cx).into_any_element(),
        };
        div()
            .min_h_full()
            .p_6()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(glyph("folder", 34., COLOR_ACCENT_CERENKOV))
            .child(
                div()
                    .mt_3()
                    .mb_6()
                    .text_size(px(22.))
                    .line_height(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Nuevo proyecto"),
            )
            .child(
                // Con el mismo alto en los dos casos, elegir no mueve la página.
                column().max_w(px(440.)).min_h(px(330.)).child(self.sources(cx)).child(fields),
            )
    }

    fn session(&self, session: &Session) -> Stateful<Div> {
        let (model, id) = (self.model.clone(), session.id);
        let (state, color) = session_look(session);
        let changes = match session.diff.files {
            0 => None,
            1 => Some("1 archivo cambiado".to_owned()),
            n => Some(format!("{n} archivos cambiados")),
        };
        let quiet = session.status == SessionStatus::Waiting;
        row(("project-session", id.0), false)
            .h(px(44.))
            .px_3()
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_session(id)))
            .child(logo(session.engine.backend, 16.))
            .child(div().flex_1().min_w_0().truncate().child(session.title.clone()))
            .child(
                muted()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(SMALL)
                    .child(glyph("branch", 13., COLOR_TEXT_MUTED))
                    .child(session.base_branch.clone()),
            )
            .children(changes.map(|c| muted().flex_none().text_size(SMALL).child(c)))
            .when(!quiet, |d| d.child(badge(state, color).text_size(SMALL)))
            .child(muted().flex_none().text_size(SMALL).child(text::ago(session.created_at)))
    }

    fn page(&self, project: &Project, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let online = model.online();
        let sessions: Vec<_> =
            model.sessions_of(Some(project.id)).map(|s| self.session(s)).collect();
        let renaming = self.renaming.as_ref().filter(|(id, _)| *id == project.id);
        let name: AnyElement = match renaming {
            Some((_, input)) => div().w(px(320.)).child(input.clone()).into_any_element(),
            None => div()
                .truncate()
                .text_size(px(22.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(project.name.clone())
                .into_any_element(),
        };
        let (edited, model, id) = (project.clone(), self.model.clone(), project.id);
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(sign("folder", COLOR_ACCENT_CERENKOV))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(muted().truncate().text_size(SMALL).child(short_path(&project.repo))),
            )
            .child(button("rename", "Cambiar nombre", Look::Ghost, online).on_click(cx.listener(
                move |this, _, window, cx| {
                    if online {
                        this.rename(&edited, window, cx)
                    }
                },
            )))
            .child(button("remove", "Quitar", Look::Ghost, online).on_click(move |ev, _, cx| {
                if online && ev.click_count() == 1 {
                    act(&model, cx, |m| m.remove_project(id))
                }
            }))
            .child(
                button("start", "", Look::Solid(COLOR_ACCENT_CERENKOV), true)
                    .aria_label("Nueva sesión")
                    .child(glyph("plus", 15., COLOR_TEXT_ON_ACCENT))
                    .child("Nueva sesión")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx)),
            );
        let empty = sessions.is_empty();
        div()
            .mx_auto()
            .w_full()
            .max_w(px(900.))
            .px_6()
            .py_6()
            .flex()
            .flex_col()
            .gap_8()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading("Sesiones"))
                    .when(empty, |d| {
                        d.child(
                            card().p_6().flex().justify_center().child(
                                muted().child("Este proyecto aún no tiene sesiones abiertas."),
                            ),
                        )
                    })
                    .when(!empty, |d| d.child(card().p_1().children(sessions))),
            )
    }
}

impl Render for ProjectView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let project = match model.view {
            View::Project(id) => model.project(id).cloned(),
            _ => None,
        };
        let content = match project {
            Some(project) => self.page(&project, cx),
            None => self.form(cx),
        };
        div()
            .id("project")
            .key_context("Menu")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .size_full()
            .overflow_y_scroll()
            .child(content)
    }
}
