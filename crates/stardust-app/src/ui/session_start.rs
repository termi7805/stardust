//! Una sesión nueva: se escribe el primer mensaje y ya está.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Focusable, FontWeight, Window, div, prelude::*, px, svg};
use stardust_core::{Backend, Engine};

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
    backend: Backend,
    model_name: Entity<TextInput>,
    recent: Vec<String>,
    /// Se está escribiendo la ruta de otro repositorio.
    other: bool,
    error: Option<String>,
}

impl SessionStart {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::STATUS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::STATUS) && model.read(cx).backends.is_none() {
                act(&model, cx, Model::read_backends);
            }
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
        let Settings { recent, repo: last, engine } = Settings::load();
        let recent = if recent.is_empty() && !last.is_empty() { vec![last] } else { recent };
        let repo = cx.new(|cx| {
            let mut input = TextInput::new("~/proyectos/mi-repo", 1, cx);
            input.set_text(recent.first().cloned().unwrap_or_default(), cx);
            input
        });
        let input = cx.new(|cx| TextInput::new("¿Qué quieres hacer?", 4, cx));
        let model_name = cx.new(|cx| {
            let mut input = TextInput::new("modelo predeterminado", 1, cx);
            input.set_text(engine.model.unwrap_or_default(), cx);
            input
        });
        let backend = engine.backend;
        Self {
            model,
            input,
            repo,
            backend,
            model_name,
            other: recent.is_empty(),
            recent,
            error: None,
        }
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
        let name = self.model_name.read(cx).text().trim().to_owned();
        let engine = Engine::new(self.backend, Some(name.as_str()).filter(|n| !n.is_empty()));
        self.error = if let Some(problem) = self.problem(self.backend, cx) {
            Some(problem)
        } else if !engine.valid() {
            Some("Modelo: el nombre no es válido".into())
        } else {
            repo_error(&repo).map(|e| format!("Repositorio: {e}"))
        };
        if self.error.is_none() {
            let path = repo.display().to_string();
            self.recent.retain(|r| *r != path);
            self.recent.insert(0, path);
            self.recent.truncate(MAX_RECENT);
            self.other = false;
            let settings = Settings {
                recent: self.recent.clone(),
                engine: engine.clone(),
                ..Settings::load()
            };
            act(&self.model, cx, |m| {
                if let Err(e) = settings.save() {
                    m.fail(format!("No se ha podido recordar el repositorio: {e}"));
                }
                m.start_session(repo, engine, text)
            });
        }
        cx.notify();
    }

    /// Por qué no se puede usar. Mientras no se sepa, decide el daemon.
    fn problem(&self, backend: Backend, cx: &Context<Self>) -> Option<String> {
        let backends = self.model.read(cx).backends.as_ref()?;
        let problem = backends.iter().find(|b| b.backend == backend)?.problem.as_ref()?;
        let label = backend.label();
        Some(if problem.starts_with(label) {
            problem.clone()
        } else {
            format!("{label}: {problem}")
        })
    }

    fn agents(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chips = Backend::ALL.map(|backend| {
            let problem = self.problem(backend, cx);
            let look = if self.backend == backend { Look::Outline } else { Look::Ghost };
            button(backend.label(), backend.label(), look, problem.is_none()).on_click(cx.listener(
                move |this, _, window, cx| {
                    // Al que no está listo no se cambia, pero se cuenta qué le falta.
                    this.error = problem.clone();
                    if problem.is_none() && this.backend != backend {
                        this.backend = backend;
                        // Los nombres de modelo no valen de uno a otro.
                        this.model_name.update(cx, |input, cx| input.set_text("", cx));
                        window.focus(&this.input.focus_handle(cx), cx);
                    }
                    cx.notify();
                },
            ))
        });
        let model = div().w(px(200.)).child(self.model_name.clone());
        div().flex().items_center().gap_1().children(chips).child(model.ml_2())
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
                    .child("Nueva sesión"),
            )
            .child(self.agents(cx))
            .child(
                composer(self.input.clone(), self.repositories(cx), send)
                    .on_action(cx.listener(|this, _: &Send, _, cx| this.send(cx))),
            )
            .children(self.error.clone().map(|e| {
                div().max_w(px(700.)).text_center().text_color(COLOR_SEMANTIC_FAULT).child(e)
            }))
    }
}
