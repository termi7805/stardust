//! Formulario de un job nuevo. Cada error se enseña junto a su campo.

use std::path::{Path, PathBuf};

use gpui::{
    Context, Div, Entity, EventEmitter, Focusable, FontWeight, Window, div, prelude::*, px,
};
use stardust_core::{Backend, Delivery, Engine, Engines, Job, SpecError};

use super::{Confirm, act, input::TextInput, phases::engine_label, watch, widgets::*};
use crate::{
    model::{Changes, Create, Issue, Model},
    settings::Settings,
    theme::*,
};

/// El formulario ya no hace falta: el job está creado o la persona lo descarta.
pub struct Finished;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Repo,
    Issue,
    Name,
    Task,
    Check,
    Branch,
    Engines,
}

/// Motor de un tipo de trabajo, a medida.
struct Custom {
    backend: Backend,
    model: Entity<TextInput>,
}

pub struct NewJobForm {
    model: Entity<Model>,
    repo: Entity<TextInput>,
    from_issue: bool,
    issue: Entity<TextInput>,
    /// Enlace de la issue que ha rellenado la tarea.
    source: Option<String>,
    name: Entity<TextInput>,
    task: Entity<TextInput>,
    check: Entity<TextInput>,
    delivery: Delivery,
    custom: bool,
    deep: Custom,
    standard: Custom,
    advanced: bool,
    branch: Entity<TextInput>,
    setup: Entity<TextInput>,
    errors: Vec<(Field, String)>,
}

impl EventEmitter<Finished> for NewJobForm {}

impl NewJobForm {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        act(&model, cx, Model::reset_create);
        watch(&model, Changes::CREATE | Changes::STATUS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::STATUS) && model.read(cx).backends.is_none() {
                act(&model, cx, Model::read_backends);
            }
            if !changes.intersects(Changes::CREATE) {
                return;
            }
            if model.read(cx).create == Create::Created {
                cx.emit(Finished);
            }
            this.fill_from_issue(cx);
        })
        .detach();
        let last = Settings::load();
        let mut field = |placeholder: &'static str, rows, text: &str| {
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder, rows, cx);
                input.set_text(text.to_owned(), cx);
                input
            })
        };
        let form = Self {
            repo: field("/ruta/al/repositorio", 1, &last.repo),
            from_issue: false,
            issue: field("123", 1, ""),
            source: None,
            name: field("Un título corto", 1, ""),
            task: field("Qué hay que hacer y cómo se sabrá que está bien.", 5, ""),
            check: field("pnpm check", 1, &last.check),
            delivery: Delivery::PullRequest,
            custom: false,
            deep: Custom { backend: Backend::Claude, model: field("predeterminado", 1, "") },
            standard: Custom { backend: Backend::Claude, model: field("predeterminado", 1, "") },
            advanced: false,
            branch: field("main", 1, "main"),
            setup: field("pnpm install", 1, &last.setup),
            errors: vec![],
            model,
        };
        let first = if last.repo.is_empty() { &form.repo } else { &form.name };
        window.focus(&first.focus_handle(cx), cx);
        form
    }

    fn text(input: &Entity<TextInput>, cx: &Context<Self>) -> String {
        input.read(cx).text().trim().to_owned()
    }

    fn fill_from_issue(&mut self, cx: &mut Context<Self>) {
        let Issue::Ready { title, body, url } = self.model.read(cx).issue.clone() else { return };
        if self.source.as_ref() == Some(&url) {
            return;
        }
        self.name.update(cx, |input, cx| input.set_text(title, cx));
        self.task.update(cx, |input, cx| input.set_text(body, cx));
        self.source = Some(url);
        cx.notify();
    }

    fn read_issue(&mut self, cx: &mut Context<Self>) {
        self.errors.clear();
        let repo = expand_home(&Self::text(&self.repo, cx));
        if let Some(error) = repo_error(&repo) {
            self.errors.push((Field::Repo, error.into()));
        }
        let number = Self::text(&self.issue, cx).trim_start_matches('#').parse::<u64>();
        match number {
            Ok(number) if number > 0 && self.errors.is_empty() => {
                // Volver a leerla rellena otra vez los campos.
                self.source = None;
                act(&self.model, cx, |m| m.read_issue(repo, number));
            }
            Ok(1..) => {}
            _ => self.errors.push((Field::Issue, "escribe el número de la issue".into())),
        }
        cx.notify();
    }

    fn engines(&self, cx: &Context<Self>) -> Engines {
        if !self.custom {
            return Engines::recommended();
        }
        let engine = |custom: &Custom| {
            let model = Self::text(&custom.model, cx);
            Engine::new(custom.backend, Some(model.as_str()).filter(|m| !m.is_empty()))
        };
        Engines { deep: engine(&self.deep), standard: engine(&self.standard) }
    }

    /// Por qué no se puede usar un motor; `None` si está listo o aún no se sabe.
    fn problem(&self, backend: Backend, cx: &Context<Self>) -> Option<String> {
        let backends = self.model.read(cx).backends.as_ref()?;
        match backends.iter().find(|b| b.backend == backend) {
            Some(info) => info.problem.clone(),
            None => Some("no disponible".into()),
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        if !model.online() || model.create == Create::Sending {
            return;
        }
        let job = Job {
            name: Self::text(&self.name, cx),
            repo: expand_home(&Self::text(&self.repo, cx)),
            base_branch: Self::text(&self.branch, cx),
            task: Self::text(&self.task, cx),
            setup: Self::text(&self.setup, cx),
            check: Self::text(&self.check, cx),
            engines: self.engines(cx),
            delivery: self.delivery,
        };
        self.errors = errors(&job);
        for engine in [&job.engines.deep, &job.engines.standard] {
            if let Some(problem) = self.problem(engine.backend, cx) {
                let error = format!("{}: {problem}", engine.backend.label());
                if !self.errors.iter().any(|(_, e)| *e == error) {
                    self.errors.push((Field::Engines, error));
                }
            }
        }
        // Un error plegado no se vería.
        self.advanced |= self.errors.iter().any(|(field, _)| *field == Field::Branch);
        if self.errors.is_empty() {
            let last = Settings {
                repo: job.repo.display().to_string(),
                setup: job.setup.clone(),
                check: job.check.clone(),
            };
            let spec = job.spec();
            act(&self.model, cx, |m| {
                if let Err(e) = last.save() {
                    m.fail(format!("No se han podido recordar los valores del formulario: {e}"));
                }
                m.create(spec)
            });
        }
        cx.notify();
    }

    fn error(&self, field: Field) -> Option<Div> {
        let mut errors = self.errors.iter().filter(|(f, _)| *f == field).peekable();
        errors.peek()?;
        let lines = errors.map(|(_, e)| div().child(e.clone()));
        Some(div().text_color(COLOR_SEMANTIC_FAULT).children(lines))
    }

    fn issue_row(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let reading = model.issue == Issue::Reading;
        let enabled = model.online() && !reading;
        let failed = match &model.issue {
            Issue::Failed(e) => Some(format!("No se ha podido leer: {e}")),
            _ => None,
        };
        let read = cx.listener(move |this, _, _, cx| {
            if enabled {
                this.read_issue(cx)
            }
        });
        let label = if reading { "Leyendo…" } else { "Leer issue" };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("Número")
                    .child(div().w(px(120.)).child(self.issue.clone()))
                    .child(button("read-issue", label, Look::Outline, enabled).on_click(read)),
            )
            .children(self.error(Field::Issue))
            .children(failed.map(|e| div().text_color(COLOR_SEMANTIC_FAULT).child(e)))
            .children(self.source.clone().map(|url| {
                div().text_color(COLOR_SEMANTIC_CHECKPOINT).child(format!(
                    "Este texto viene de fuera ({url}). Revísalo y edítalo antes de lanzar: es lo \
                     que obedecerán los agentes."
                ))
            }))
    }

    fn engine_row(
        &self,
        label: &'static str,
        detail: &'static str,
        pick: fn(&mut Self) -> &mut Custom,
        custom: &Custom,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().flex().gap_2().child(label).child(muted().child(detail)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(Backend::ALL.map(|backend| {
                        let enabled = self.problem(backend, cx).is_none();
                        let id = format!("{label}-{}", backend.label());
                        choice(
                            gpui::SharedString::from(id),
                            backend.label(),
                            custom.backend == backend,
                            enabled,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if enabled {
                                pick(this).backend = backend;
                                cx.notify();
                            }
                        }))
                    }))
                    .child(muted().ml_3().child("Modelo"))
                    .child(div().flex_1().child(custom.model.clone())),
            )
    }

    fn agents(&self, cx: &mut Context<Self>) -> Div {
        let mode = |id: &'static str, label, custom: bool| {
            choice(id, label, self.custom == custom, true).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.custom = custom;
                    cx.notify();
                },
            ))
        };
        let modes = div()
            .flex()
            .gap_1()
            .child(mode("recommended", "Recomendado", false))
            .child(mode("custom", "A medida", true));
        let known = self.model.read(cx).backends.is_some();
        let problems: Vec<_> = Backend::ALL
            .into_iter()
            .filter_map(|b| Some(format!("{}: {}", b.label(), self.problem(b, cx)?)))
            .collect();
        let recommended = Engines::recommended();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(modes)
            .when(!self.custom, |d| {
                d.child(muted().child(format!(
                    "{} para analizar, implementar y revisar; {} para las correcciones.",
                    engine_label(&recommended.deep),
                    engine_label(&recommended.standard)
                )))
            })
            .when(self.custom, |d| {
                let deep: fn(&mut Self) -> &mut Custom = |this| &mut this.deep;
                let standard: fn(&mut Self) -> &mut Custom = |this| &mut this.standard;
                d.child(self.engine_row(
                    "Trabajo profundo",
                    "analizar, implementar y revisar",
                    deep,
                    &self.deep,
                    cx,
                ))
                .child(self.engine_row(
                    "Correcciones",
                    "arreglar lo que falle",
                    standard,
                    &self.standard,
                    cx,
                ))
                .when(!known, |d| d.child(muted().child("Comprobando qué motores están listos…")))
                .children(problems.into_iter().map(|p| muted().child(p)))
            })
            .children(self.error(Field::Engines))
    }
}

/// `~/x` no lo entiende nadie más que la shell.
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

/// Todo lo que falta o está mal, cada cosa con su campo.
fn errors(job: &Job) -> Vec<(Field, String)> {
    let mut errors: Vec<(Field, String)> = vec![];
    let mut add = |field, error: &str| errors.push((field, error.to_owned()));
    if let Some(error) = repo_error(&job.repo) {
        add(Field::Repo, error);
    }
    if job.task.is_empty() {
        add(Field::Task, "describe la tarea");
    }
    if job.check.is_empty() {
        add(Field::Check, "hace falta: decide si el trabajo vale");
    }
    // Las reglas del dominio, de una en una: `validate` se detiene en la primera.
    let mut probe = job.clone();
    while let Err(error) = probe.clone().spec().validate() {
        match &error {
            SpecError::BadName => {
                add(Field::Name, "escribe un título de una línea, de 120 caracteres como mucho");
                probe.name = "x".into();
            }
            SpecError::BadBranch(_) => {
                add(Field::Branch, "no es un nombre de rama válido");
                probe.base_branch = "x".into();
            }
            SpecError::BadModel(_) => {
                add(Field::Engines, &error.to_string());
                probe.engines = Engines::default();
            }
            SpecError::RelativeRepo => probe.repo = "/".into(), // Ya apuntado.
            SpecError::EmptyWork(_) => probe.check = "x".into(), // Ya apuntado.
            _ => {
                add(Field::Task, &error.to_string());
                break;
            }
        }
    }
    errors
}

impl Render for NewJobForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let sending = model.create == Create::Sending;
        let enabled = model.online() && !sending;
        let failure = match &model.create {
            Create::Failed(error) => Some(format!("No se ha creado: {error}")),
            _ if !self.errors.is_empty() => Some("Revisa los campos marcados.".to_owned()),
            _ => None,
        };
        let field = |label: &'static str, hint: &'static str, control: Div, id: Option<Field>| {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(muted().child(hint)),
                )
                .child(control)
                .children(id.and_then(|id| self.error(id)))
        };
        let input = |input: &Entity<TextInput>| div().child(input.clone());
        let source = |id: &'static str, label, issue: bool| {
            choice(id, label, self.from_issue == issue, true).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.from_issue = issue;
                    cx.notify();
                },
            ))
        };
        let sources = div()
            .flex()
            .gap_1()
            .child(source("write", "Escribirla", false))
            .child(source("issue", "Desde una issue de GitHub", true));
        let deliver = |id: &'static str, label, delivery: Delivery| {
            choice(id, label, self.delivery == delivery, true).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.delivery = delivery;
                    cx.notify();
                },
            ))
        };
        let branch = Self::text(&self.branch, cx);
        let deliveries = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(deliver("pr", "PR en borrador", Delivery::PullRequest))
                    .child(deliver("merge", "Fusionar en local", Delivery::Merge)),
            )
            .child(muted().child(match self.delivery {
                Delivery::PullRequest => {
                    format!("Se sube una rama y se abre un PR en borrador contra {branch}.")
                }
                Delivery::Merge => format!("Se fusiona en la rama {branch} de tu repositorio."),
            }));
        let advanced = if self.advanced {
            "▾ Opciones avanzadas".to_owned()
        } else {
            let setup = Self::text(&self.setup, cx);
            let setup = if setup.is_empty() { "sin preparación".into() } else { setup };
            format!("▸ Opciones avanzadas: rama base {branch} · {setup}")
        };
        let issue = self.from_issue.then(|| self.issue_row(cx));
        let agents = self.agents(cx);
        let content = div()
            .mx_auto()
            .w_full()
            .max_w(px(760.))
            .px_6()
            .py_5()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(18.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Nuevo job"),
                    )
                    .child(muted().child(
                        "Los agentes trabajan en una copia aislada. Nada se entrega sin que lo \
                         apruebes.",
                    )),
            )
            .child(field("Repositorio", "", input(&self.repo), Some(Field::Repo)))
            .child(field("Tarea", "", sources, None).children(issue))
            .child(field("Título", "", input(&self.name), Some(Field::Name)))
            .child(field("Descripción", "", input(&self.task), Some(Field::Task)))
            .child(field(
                "Comprobación",
                "la orden que decide si el trabajo vale; debe terminar con código 0",
                input(&self.check),
                Some(Field::Check),
            ))
            .child(field("Al aprobar", "", deliveries, None))
            .child(field("Agentes", "", agents, None))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(div().flex().child(
                        button("advanced", advanced, Look::Ghost, true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.advanced = !this.advanced;
                                cx.notify();
                            },
                        )),
                    ))
                    .when(self.advanced, |d| {
                        d.child(field(
                            "Rama base",
                            "de la que se parte y a la que se entrega",
                            input(&self.branch),
                            Some(Field::Branch),
                        ))
                        .child(field(
                            "Preparación",
                            "opcional; se ejecuta antes de empezar",
                            input(&self.setup),
                            None,
                        ))
                    }),
            );
        div()
            .key_context("Form")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.submit(cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(div().id("form").flex_1().min_h_0().overflow_y_scroll().child(content))
            .child(
                // Siempre a la vista, aunque el formulario no quepa.
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(COLOR_BORDER_SUBTLE)
                    .bg(COLOR_SURFACE_CHROME)
                    .child(
                        div()
                            .mx_auto()
                            .w_full()
                            .max_w(px(760.))
                            .px_6()
                            .py_2p5()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(COLOR_SEMANTIC_FAULT)
                                    .line_clamp(3)
                                    .children(failure),
                            )
                            .child(
                                button("discard", "Descartar", Look::Ghost, true)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Finished))),
                            )
                            .child(
                                button(
                                    "create",
                                    if sending { "Creando…" } else { "Lanzar el job" },
                                    Look::Solid(COLOR_ACCENT_CERENKOV),
                                    enabled,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_problem_is_reported_next_to_its_field() {
        let mut job = Job {
            name: String::new(),
            repo: "relativa".into(),
            base_branch: "-x".into(),
            task: String::new(),
            setup: String::new(),
            check: String::new(),
            engines: Engines::all(Engine::new(Backend::Codex, Some("--malo"))),
            delivery: Delivery::Merge,
        };
        let fields = |job: &Job| errors(job).into_iter().map(|(f, _)| f).collect::<Vec<_>>();
        use Field::{Branch, Check, Name, Repo, Task};
        for field in [Repo, Task, Check, Name, Branch, Field::Engines] {
            let found = fields(&job).iter().filter(|f| **f == field).count();
            assert_eq!(found, 1);
        }
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        job.repo = repo.path().into();
        job.name = "Tarea".into();
        job.base_branch = "main".into();
        job.task = "x".into();
        job.check = "true".into();
        job.engines = Engines::default();
        assert!(errors(&job).is_empty());
    }
}
