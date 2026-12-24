//! Una sesión nueva: se escribe el primer mensaje y ya está.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Focusable, FontWeight, Window, div, prelude::*, px, svg};
use stardust_core::Engine;

use super::{
    act,
    input::TextInput,
    session::{Send, composer},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Create, Model},
    settings::Settings,
    theme::*,
};

const MAX_RECENT: usize = 5;

pub struct SessionStart {
    model: Entity<Model>,
    input: Entity<TextInput>,
    repo: Entity<TextInput>,
    recent: Vec<String>,
    /// Se está escribiendo la ruta de otro repositorio.
    other: bool,
    error: Option<String>,
}

impl SessionStart {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::STATUS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if !changes.intersects(Changes::SESSIONS) {
                return;
            }
            let starting = model.read(cx).starting.clone();
            match starting {
                Create::Created => {
                    this.input.update(cx, |input, cx| input.set_text("", cx));
                    act(&model, cx, |m| m.starting = Create::Idle);
                }
                Create::Failed(e) => this.error = Some(e),
                Create::Idle | Create::Sending => {}
            }
            cx.notify();
        })
        .detach();
        let Settings { recent, repo: last, .. } = Settings::load();
        let recent = if recent.is_empty() && !last.is_empty() { vec![last] } else { recent };
        let repo = cx.new(|cx| {
            let mut input = TextInput::new("~/proyectos/mi-repo", 1, cx);
            input.set_text(recent.first().cloned().unwrap_or_default(), cx);
            input
        });
        let input = cx.new(|cx| TextInput::new("¿Qué quieres hacer?", 4, cx));
        Self { model, input, repo, other: recent.is_empty(), recent, error: None }
    }

    /// Sin repositorio aún, lo primero es elegirlo.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self.repo.read(cx).text().trim().is_empty();
        let first = if empty { &self.repo } else { &self.input };
        window.focus(&first.focus_handle(cx), cx);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let model = self.model.read(cx);
        if text.is_empty() || !model.online() || model.starting == Create::Sending {
            return;
        }
        let repo = expand_home(self.repo.read(cx).text().trim());
        self.error = repo_error(&repo).map(|e| format!("Repositorio: {e}"));
        if self.error.is_none() {
            let path = repo.display().to_string();
            self.recent.retain(|r| *r != path);
            self.recent.insert(0, path);
            self.recent.truncate(MAX_RECENT);
            self.other = false;
            let settings = Settings { recent: self.recent.clone(), ..Settings::load() };
            act(&self.model, cx, |m| {
                if let Err(e) = settings.save() {
                    m.fail(format!("No se ha podido recordar el repositorio: {e}"));
                }
                m.start_session(repo, Engine::default(), text)
            });
        }
        cx.notify();
    }

    fn repositories(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chosen = self.repo.read(cx).text().trim().to_owned();
        let chips = self.recent.iter().enumerate().map(|(ix, path)| {
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            let on = !self.other && *path == chosen;
            let look = if on { Look::Outline } else { Look::Ghost };
            let path = path.clone();
            button(("repo", ix), name, look, true).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.repo.update(cx, |input, cx| input.set_text(path.clone(), cx));
                    (this.other, this.error) = (false, None);
                    window.focus(&this.input.focus_handle(cx), cx);
                    cx.notify();
                },
            ))
        });
        let other = button("other", "Otro…", Look::Ghost, true).on_click(cx.listener(
            |this, _, window, cx| {
                this.other = true;
                this.repo.update(cx, |input, cx| input.set_text("", cx));
                window.focus(&this.repo.focus_handle(cx), cx);
                cx.notify();
            },
        ));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(chips.collect::<Vec<_>>())
            .map(|d| {
                if self.other {
                    d.child(div().w(px(320.)).child(self.repo.clone()))
                } else {
                    d.child(other)
                }
            })
    }
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

fn repo_error(repo: &Path) -> Option<&'static str> {
    if !repo.is_absolute() {
        Some("escribe la ruta completa, desde / o ~/")
    } else if !repo.is_dir() {
        Some("esta carpeta no existe")
    } else if !repo.join(".git").exists() {
        Some("no es la raíz de un repositorio git")
    } else {
        None
    }
}

impl Render for SessionStart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let sending = model.starting == Create::Sending;
        let ready = model.online() && !sending;
        let label = if sending { "Abriendo…" } else { "Empezar" };
        let send = button("start", label, Look::Solid(COLOR_ACCENT_CERENKOV), ready)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(COLOR_SURFACE_VOID)
            .text_size(TITLE)
            .line_height(px(20.))
            .child(svg().path("dust").size(px(36.)).text_color(COLOR_ACCENT_CERENKOV))
            .child(
                div()
                    .text_size(px(22.))
                    .line_height(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Nueva sesión con Claude Code"),
            )
            .child(
                composer(self.input.clone(), self.repositories(cx), send)
                    .on_action(cx.listener(|this, _: &Send, _, cx| this.send(cx))),
            )
            .children(self.error.clone().map(|e| div().text_color(COLOR_SEMANTIC_FAULT).child(e)))
    }
}
