//! Una sesión nueva: se escribe el primer mensaje y ya está.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight,
    SharedString, Stateful, Window, anchored, deferred, div, prelude::*, px, svg,
};
use stardust_core::{Backend, Engine, Place, Project, ProjectId, protocol::ModelInfo};

use super::{
    Confirm, Dismiss, act,
    input::TextInput,
    session::{Send, TEXT_W, composer},
    watch,
    widgets::*,
};
use crate::{
    launch,
    model::{Changes, Create, Model, Offer},
    settings::Settings,
    theme::*,
};

const MAX_RECENT: usize = 5;
/// Mientras la persona inicia sesión en la terminal: diez minutos.
const LOGIN_CHECKS: u32 = 200;
const LOGIN_EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Repo,
    Branch,
    Agent,
}

pub struct SessionStart {
    model: Entity<Model>,
    input: Entity<TextInput>,
    /// Proyecto elegido; si no, la sesión es independiente.
    project: Option<ProjectId>,
    /// Carpeta elegida para una independiente.
    repo: String,
    /// Rama elegida; si no, la activa en la carpeta.
    base: Option<String>,
    /// La de otro, mientras se escribe.
    path: Entity<TextInput>,
    backend: Backend,
    /// Vacío: el predeterminado del agente.
    model_name: String,
    /// Nombre de otro modelo, mientras se escribe.
    typed: Entity<TextInput>,
    /// Si se está escribiendo.
    typing: bool,
    /// Lo que se enfoca al abrir el menú de agentes.
    menu_focus: FocusHandle,
    recent: Vec<String>,
    menu: Option<Menu>,
    /// Agente cuyos modelos enseña el menú.
    shown: Backend,
    /// Si enseña también los modelos anteriores.
    older: bool,
    error: Option<String>,
}

impl SessionStart {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::STATUS | Changes::PROJECTS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::STATUS) {
                this.read_branches(cx);
            }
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
                Create::Failed(e) => {
                    this.error = Some(e);
                    // Se cuenta una vez: si no, volvería con cualquier otro cambio.
                    act(&model, cx, |m| m.starting = Create::Idle);
                }
                Create::Idle | Create::Sending => {}
            }
            cx.notify();
        })
        .detach();
        let Settings { recent, repo: last, project, engine } = Settings::load();
        let recent = if recent.is_empty() && !last.is_empty() { vec![last] } else { recent };
        let repo = recent.first().cloned().unwrap_or_default();
        let path = cx.new(|cx| TextInput::new("Otra carpeta: ~/proyectos/mi-repo", 1, cx));
        let input = cx.new(|cx| TextInput::new("¿Qué quieres hacer?", 10, cx).bare());
        let typed = cx.new(|cx| TextInput::new("Nombre del modelo", 1, cx).bare());
        let model_name = engine.model.unwrap_or_default();
        let backend = engine.backend;
        Self {
            model,
            input,
            project,
            repo,
            base: None,
            backend,
            model_name,
            typed,
            typing: false,
            menu_focus: cx.focus_handle(),
            path,
            recent,
            menu: None,
            shown: backend,
            older: false,
            error: None,
        }
    }

    /// El proyecto elegido, si sigue existiendo.
    fn project<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Project> {
        self.model.read(cx).project(self.project?)
    }

    pub fn choose_project(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.project, self.base, self.error) = (Some(project), None, None);
        self.read_branches(cx);
        self.close(window, cx);
    }

    /// Dónde se abriría la sesión.
    fn place(&self, cx: &Context<Self>) -> Option<Place> {
        match self.project(cx) {
            Some(project) => Some(Place::Project { project: project.id }),
            None if self.repo.is_empty() => None,
            None => Some(Place::Folder { repo: PathBuf::from(&self.repo) }),
        }
    }

    fn read_branches(&self, cx: &mut Context<Self>) {
        if let Some(place) = self.place(cx) {
            act(&self.model, cx, |m| m.read_branches(place));
        }
    }

    /// Al llegar a la página: las ramas pueden haber cambiado desde la última vez.
    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_branches(cx);
        self.focus(window, cx);
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
    }

    fn open(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu == Some(menu) {
            return self.close(window, cx);
        }
        self.menu = Some(menu);
        (self.shown, self.error) = (self.backend, None);
        self.older = self.offered(self.backend, cx).iter().any(|m| m.older && self.chosen(m));
        if menu == Menu::Branch {
            self.read_branches(cx);
        }
        if menu == Menu::Agent {
            act(&self.model, cx, Model::read_backends);
            self.read_models(cx);
        }
        // Se escribe aparte de lo elegido, que solo cambia al confirmar.
        self.typed.update(cx, |input, cx| input.set_text("", cx));
        self.typing = false;
        let focus = match menu {
            Menu::Repo => self.path.focus_handle(cx),
            Menu::Branch | Menu::Agent => self.menu_focus.clone(),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // El fallo de un menú se lee dentro de él.
        (self.menu, self.error) = (None, None);
        self.focus(window, cx);
        cx.notify();
    }

    fn choose_repo(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        (self.project, self.repo, self.base, self.error) = (None, path, None, None);
        self.read_branches(cx);
        self.path.update(cx, |input, cx| input.set_text("", cx));
        self.close(window, cx);
    }

    fn choose_model(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem(self.shown, cx).is_none() {
            (self.backend, self.model_name, self.error) = (self.shown, name, None);
        }
        self.close(window, cx);
    }

    /// Intro en un menú: da por bueno lo escrito.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu == Some(Menu::Agent) {
            let name = self.typed.read(cx).text().trim().to_owned();
            let engine = Engine::new(self.shown, Some(&name));
            if name.is_empty() {
                self.close(window, cx);
            } else if engine.valid() {
                self.choose_model(name, window, cx);
            }
            return;
        }
        if self.menu == Some(Menu::Branch) {
            return self.close(window, cx);
        }
        let typed = self.path.read(cx).text().trim().to_owned();
        if typed.is_empty() {
            return self.close(window, cx);
        }
        let path = expand_home(&typed);
        match repo_error(&path) {
            Some(e) => self.error = Some(format!("Repositorio: {e}")),
            None => self.choose_repo(path.display().to_string(), window, cx),
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let model = self.model.read(cx);
        if text.is_empty() || !model.online() || model.starting == Create::Sending {
            return;
        }
        let project = self.project(cx).cloned();
        if project.is_none() && self.repo.is_empty() {
            self.menu = None;
            return self.open(Menu::Repo, window, cx);
        }
        let repo = project.as_ref().map_or_else(|| PathBuf::from(&self.repo), |p| p.repo.clone());
        let name = Some(self.model_name.as_str()).filter(|n| !n.is_empty());
        let engine = Engine::new(self.backend, name);
        self.error = if let Some(problem) = self.problem(self.backend, cx) {
            Some(problem)
        } else if !engine.valid() {
            Some("Modelo: el nombre no es válido".into())
        } else {
            repo_error(&repo).map(|e| format!("Repositorio: {e}"))
        };
        if self.error.is_none() {
            let place = match &project {
                Some(project) => Place::Project { project: project.id },
                None => {
                    self.recent.retain(|r| *r != self.repo);
                    self.recent.insert(0, self.repo.clone());
                    self.recent.truncate(MAX_RECENT);
                    Place::Folder { repo }
                }
            };
            let settings = Settings {
                project: project.map(|p| p.id),
                recent: self.recent.clone(),
                engine: engine.clone(),
                ..Settings::load()
            };
            let base = self.base.clone();
            act(&self.model, cx, |m| {
                if let Err(e) = settings.save() {
                    m.fail(format!("No se ha podido recordar el repositorio: {e}"));
                }
                m.start_session(place, base, engine, text)
            });
        }
        cx.notify();
    }

    /// Por qué no se puede usar. Mientras no se sepa, decide el daemon.
    fn problem(&self, backend: Backend, cx: &Context<Self>) -> Option<String> {
        let backends = self.model.read(cx).backends.as_ref()?;
        let problem = backends.iter().find(|b| b.backend == backend)?.session_problem.as_ref()?;
        let label = backend.label();
        Some(if problem.contains(label) { problem.clone() } else { format!("{label}: {problem}") })
    }

    /// Los que se pueden elegir. Los de Claude Code se saben de antemano; los demás los dice su
    /// herramienta y dependen de la cuenta.
    fn offered(&self, backend: Backend, cx: &Context<Self>) -> Vec<ModelInfo> {
        let model = |(label, name): &(&str, &str), older| ModelInfo {
            name: (*name).into(),
            label: (*label).into(),
            older,
        };
        let mut all = vec![model(&("Predeterminado", ""), false)];
        if backend == Backend::Claude {
            all.extend(CLAUDE.iter().map(|m| model(m, false)));
            all.extend(OLDER_CLAUDE.iter().map(|m| model(m, true)));
        } else if let Some(Offer::Ready(models)) = self.model.read(cx).models.get(&backend) {
            all.extend(models.iter().cloned());
        }
        // El que se escribió a mano también se ve en la lista.
        let known = all.iter().any(|m| m.name == self.model_name);
        if backend == self.backend && !known {
            all.insert(1, model(&(&self.model_name, &self.model_name), false));
        }
        all
    }

    fn chosen(&self, model: &ModelInfo) -> bool {
        self.backend == self.shown && self.model_name == model.name
    }

    /// Pregunta por los modelos del agente que se mira, si puede usarse.
    fn read_models(&self, cx: &mut Context<Self>) {
        let backend = self.shown;
        if backend != Backend::Claude && self.problem(backend, cx).is_none() {
            act(&self.model, cx, |m| m.read_models(backend));
        }
    }

    /// Abre el inicio de sesión y se entera solo de cuándo ha terminado.
    fn login(&mut self, tool: &'static str, cx: &mut Context<Self>) {
        if let Err(e) = launch::login(tool) {
            return act(&self.model, cx, |m| m.fail(e));
        }
        let backend = self.shown;
        cx.spawn(async move |this, cx| {
            for _ in 0..LOGIN_CHECKS {
                cx.background_executor().timer(LOGIN_EVERY).await;
                let done = this.update(cx, |this, cx| {
                    let done = this.problem(backend, cx).is_none();
                    if done {
                        this.read_models(cx);
                    } else {
                        act(&this.model, cx, Model::read_backends);
                    }
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Un problema por partes: el texto, y cada orden en su recuadro para copiarla.
    fn explain(&self, problem: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let parts = problem.split('`').enumerate().map(|(ix, part)| {
            if ix % 2 == 0 {
                let part = part.trim_start_matches(['.', ',', ' ']).trim_end();
                let mut chars = part.chars();
                let first = chars.next()?.to_uppercase();
                let text = format!("{first}{}", chars.as_str());
                return Some(div().text_color(COLOR_TEXT_PRIMARY).child(text).into_any_element());
            }
            let command = part.to_owned();
            let copy = icon_button("copy", "copy", "Copiar", Look::Ghost, true).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    act(&this.model, cx, |m| m.inform("Orden copiada".into()));
                }),
            );
            let row = div()
                .id(("command", ix))
                .pl_2p5()
                .pr_1()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(RADIUS_BADGE))
                .bg(COLOR_SURFACE_VOID)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono())
                        .text_size(SMALL)
                        .child(part.to_owned()),
                )
                .child(copy);
            Some(row.into_any_element())
        });
        parts.flatten().collect()
    }

    fn repositories(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let current = self.project(cx).map(|p| p.id);
        let label = |text: &'static str| {
            muted().flex_none().px_2p5().pt_1p5().pb_1().text_size(SMALL).child(text)
        };
        let projects = model.projects.iter().map(|project| {
            let id = project.id;
            let note = div().flex_1().min_w_0().truncate().text_size(SMALL);
            option(("project", id.0), false, true)
                .flex_none()
                .child(glyph("folder", 16., COLOR_ACCENT_CERENKOV))
                .child(div().flex_none().max_w(px(220.)).truncate().child(project.name.clone()))
                .child(note.text_color(COLOR_SYNTAX_COMMENT).child(short_path(&project.repo)))
                .when(current == Some(id), |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.choose_project(id, window, cx)),
                )
        });
        let projects = projects.collect::<Vec<_>>();
        let rows = self.recent.iter().enumerate().map(|(ix, path)| {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            let note = div().flex_1().min_w_0().truncate().text_size(SMALL);
            let chosen = current.is_none() && self.repo == *path;
            let path = path.clone();
            option(("repo", ix), false, true)
                .child(glyph("folder", 16., COLOR_TEXT_MUTED))
                .child(div().flex_none().child(name.to_owned()))
                .child(note.text_color(COLOR_SYNTAX_COMMENT).child(folder.to_owned()))
                .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_repo(path.clone(), window, cx)
                }))
        });
        let rows = rows.collect::<Vec<_>>();
        let error = self.error.clone().map(|e| {
            div()
                .px_1()
                .pt_1p5()
                .pb_0p5()
                .flex()
                .items_center()
                .gap_2()
                .text_color(COLOR_SEMANTIC_FAULT)
                .child(glyph("alert", 15., COLOR_SEMANTIC_FAULT))
                .child(div().flex_1().min_w_0().child(e))
        });
        let other = div().pt_1p5().child(self.path.clone()).children(error);
        let list = div().id("projects").max_h(px(204.)).overflow_y_scroll().flex().flex_col();
        menu(420.)
            .p_1p5()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!projects.is_empty(), |d| {
                d.child(label("Proyectos")).child(list.gap_0p5().children(projects))
            })
            .child(label("Sin proyecto, en una carpeta"))
            .children(rows)
            .child(other)
    }

    /// De qué rama parte la sesión. Las abiertas en otro worktree dicen en cuál.
    fn branches(&self, cx: &mut Context<Self>) -> Div {
        let small = || muted().px_2p5().text_size(SMALL);
        let menu = menu(420.).track_focus(&self.menu_focus).p_1p5().flex().flex_col().gap_0p5();
        let Some(found) = &self.model.read(cx).branches else { return menu };
        let chosen = self.base.clone().or(found.current.clone());
        let rows = found.list.iter().map(|branch| {
            let name = branch.name.clone();
            let chosen = chosen.as_ref() == Some(&name);
            // Solo la carpeta: la ruta entera no cabe, y lo que la distingue es el final.
            let place = branch.worktree.as_deref().and_then(Path::file_name);
            let place = place.map(|p| p.to_string_lossy().into_owned());
            option(SharedString::from(format!("branch-{name}")), chosen, true)
                .flex_none()
                .child(glyph("branch", 15., COLOR_TEXT_MUTED))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .children(place.map(|p| {
                    let p = div().max_w(px(190.)).truncate().text_size(SMALL).child(p);
                    p.flex_none().text_color(COLOR_SYNTAX_COMMENT)
                }))
                .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.base = Some(name.clone());
                    this.close(window, cx);
                }))
        });
        let list = div().id("branches").max_h(px(238.)).overflow_y_scroll().flex().flex_col();
        menu.child(small().pt_1p5().pb_1().child("Partir de la rama"))
            .children(found.note.clone().map(|n| small().pb_1p5().child(n)))
            .child(list.gap_0p5().children(rows.collect::<Vec<_>>()))
            .child(small().pt_1p5().pb_1().child(
                "El agente trabaja en su propio worktree. La rama y los tuyos no cambian hasta \
                 que fusionas.",
            ))
    }

    /// A la izquierda los agentes; a la derecha, los modelos del que se mira o lo que le falta.
    fn agents(&self, cx: &mut Context<Self>) -> Div {
        let agents = Backend::ALL.map(|backend| {
            let ready = self.problem(backend, cx).is_none();
            option(backend.label(), self.shown == backend, ready)
                .child(match ready {
                    true => logo(backend, 16.),
                    false => faded_logo(backend, 16.).into_any_element(),
                })
                .child(div().flex_1().child(backend.label()))
                .when(!ready, |d| d.child(glyph("alert", 15., COLOR_SYNTAX_COMMENT)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    (this.shown, this.older, this.typing) = (backend, false, false);
                    this.read_models(cx);
                    cx.notify();
                }))
        });
        let right = match self.problem(self.shown, cx) {
            Some(problem) => div()
                .p_2p5()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(sign("alert", COLOR_SEMANTIC_CHECKPOINT))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} aún no está listo", self.shown.label())),
                        ),
                )
                .children(self.explain(&problem, cx))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .children(
                            login_name(self.shown).filter(|_| problem.contains(" login ")).map(
                                |tool| {
                                    let look = Look::Solid(COLOR_ACCENT_CERENKOV);
                                    button("login", "Iniciar sesión", look, true).on_click(
                                        cx.listener(move |this, _, _, cx| this.login(tool, cx)),
                                    )
                                },
                            ),
                        )
                        .child(button("recheck", "Comprobar de nuevo", Look::Soft, true).on_click(
                            cx.listener(|this, _, _, cx| {
                                act(&this.model, cx, Model::read_backends);
                                this.read_models(cx);
                            }),
                        )),
                ),
            None => {
                let models = self.offered(self.shown, cx);
                let has_older = models.iter().any(|m| m.older);
                // Con cuentas de varios proveedores, el mismo modelo sale en cada una.
                let provider = |m: &ModelInfo| {
                    let (provider, _) = m.name.split_once('/')?;
                    Some(SharedString::from(provider.to_owned()))
                };
                let providers: HashSet<_> = models.iter().filter_map(provider).collect();
                let (current, older): (Vec<_>, Vec<_>) = models.into_iter().partition(|m| !m.older);
                let older = older.into_iter().filter(|_| self.older);
                let rows = current.into_iter().chain(older).map(|model| {
                    let chosen = self.chosen(&model);
                    let from = provider(&model).filter(|_| providers.len() > 1);
                    let ModelInfo { name, label, .. } = model;
                    option(SharedString::from(format!("model-{name}")), chosen, true)
                        .flex_none()
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .children(from.map(|p| muted().flex_none().text_size(SMALL).child(p)))
                        .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_model(name.clone(), window, cx)
                        }))
                });
                let rows = rows.collect::<Vec<_>>();
                let note = match self.model.read(cx).models.get(&self.shown) {
                    Some(Offer::Reading) => Some("Buscando sus modelos…".to_owned()),
                    Some(Offer::Failed(e)) => {
                        Some(format!("No se han podido leer sus modelos: {e}"))
                    }
                    _ => None,
                };
                let note = note.map(|n| muted().px_2p5().py_1p5().text_size(SMALL).child(n));
                let (text, icon) = match self.older {
                    true => ("Mostrar menos", "chevron-up"),
                    false => ("Mostrar más", "chevron"),
                };
                let small = |id, text| button(id, text, Look::Ghost, true).text_size(SMALL).px_2();
                let more = small("older", text).child(glyph(icon, 12., COLOR_TEXT_MUTED)).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.older = !this.older;
                        cx.notify();
                    }),
                );
                let other = small("other", "Otro…").on_click(cx.listener(|this, _, window, cx| {
                    this.typing = true;
                    window.focus(&this.typed.focus_handle(cx), cx);
                    cx.notify();
                }));
                let foot = div().h(px(38.)).flex_none().flex().items_center();
                let foot = match self.typing {
                    true => foot
                        .pl_2p5()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(self.typed.clone()))
                        .child(
                            icon_button("use", "check", "Usar este modelo", Look::Ghost, true)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.confirm(window, cx)),
                                ),
                        ),
                    false => {
                        foot.when(has_older, |d| d.child(more)).child(div().flex_1()).child(other)
                    }
                };
                let foot = foot.mt_1().pt_1().border_t_1().border_color(COLOR_BORDER_SUBTLE);
                let list = div().id("models").max_h(px(222.)).overflow_y_scroll();
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(list.flex().flex_col().gap_0p5().children(rows))
                    .children(note)
                    .child(foot)
            }
        };
        let side = |d: Div| d.p_1p5().flex().flex_col().gap_0p5();
        menu(540.)
            .track_focus(&self.menu_focus)
            .flex()
            .child(
                side(div())
                    .w(px(176.))
                    .flex_none()
                    .border_r_1()
                    .border_color(COLOR_BORDER_SUBTLE)
                    .children(agents),
            )
            .child(side(div()).flex_1().min_w_0().child(right))
    }

    /// Lo elegido, en pequeño; al pulsarlo se abre su menú.
    fn picker(&self, which: Menu, label: String, cx: &mut Context<Self>) -> Div {
        let open = self.menu == Some(which);
        let list = open.then(|| match which {
            Menu::Repo => self.repositories(cx),
            Menu::Branch => self.branches(cx),
            Menu::Agent => self.agents(cx),
        });
        let (id, icon) = match which {
            Menu::Repo => ("pick-repo", glyph("folder", 15., COLOR_TEXT_MUTED).into_any_element()),
            Menu::Branch => {
                ("pick-branch", glyph("branch", 15., COLOR_TEXT_MUTED).into_any_element())
            }
            Menu::Agent => ("pick-agent", logo(self.backend, 15.)),
        };
        let chip = button(id, "", Look::Ghost, true)
            .aria_label(label.clone())
            .max_w_full()
            .px_2()
            .when(open, |b| b.bg(veil(0.09)).text_color(COLOR_TEXT_PRIMARY))
            .child(icon)
            .child(div().min_w_0().truncate().child(label))
            .child(glyph("chevron", 14., COLOR_TEXT_MUTED))
            // Lo de fuera cierra el menú: aquí ya lo hace el propio clic.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.open(which, window, cx)));
        div().relative().min_w_0().child(chip).children(list.map(|list| {
            let list = list
                .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)));
            // En una ventana baja se corre hacia arriba en vez de cortarse.
            let list = anchored().snap_to_window_with_margin(px(12.)).child(list);
            div().absolute().top(px(38.)).left_0().child(deferred(list))
        }))
    }

    fn pickers(&self, cx: &mut Context<Self>) -> AnyElement {
        let folder = self.repo.rsplit('/').next();
        let repo = match (self.project(cx), folder) {
            (Some(project), _) => project.name.clone(),
            (_, Some(name)) if !name.is_empty() => name.to_owned(),
            _ => "Elige un proyecto".into(),
        };
        let current = self.model.read(cx).branches.as_ref().and_then(|b| b.current.clone());
        let branch = self.place(cx).map(|_| self.base.clone().or(current));
        let branch = branch.map(|b| b.unwrap_or_else(|| "Rama".into()));
        let known = self.offered(self.backend, cx);
        let model = known.iter().find(|m| m.name == self.model_name);
        let model = model.map_or(self.model_name.as_str(), |m| &m.label);
        let agent = match self.model_name.as_str() {
            "" => self.backend.label().to_owned(),
            _ => format!("{} · {model}", self.backend.label()),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(self.picker(Menu::Repo, repo, cx).ml(px(-6.)))
            .children(branch.map(|branch| self.picker(Menu::Branch, branch, cx)))
            .child(self.picker(Menu::Agent, agent, cx))
            .into_any_element()
    }
}

/// Los actuales, con su nombre completo para que la versión sea la que se lee.
const CLAUDE: &[(&str, &str)] = &[
    ("Fable 5.2", "claude-fable-5-2"),
    ("Opus 5.6", "claude-opus-5-6"),
    ("Sonnet 5.6", "claude-sonnet-5-6"),
    ("Haiku 5.5", "claude-haiku-5-5"),
];

/// Los anteriores que siguen en servicio y sin fecha de retirada:
/// <https://platform.claude.com/docs/en/about-claude/model-deprecations>.
const OLDER_CLAUDE: &[(&str, &str)] = &[
    ("Fable 5.1", "claude-fable-5-1"),
    ("Fable 5", "claude-fable-5"),
    ("Opus 5.5", "claude-opus-5-5"),
    ("Opus 5", "claude-opus-5"),
    ("Opus 4.8", "claude-opus-4-8"),
    ("Opus 4.7", "claude-opus-4-7"),
    ("Opus 4.6", "claude-opus-4-6"),
    ("Sonnet 5.5", "claude-sonnet-5-5"),
    ("Sonnet 5", "claude-sonnet-5"),
    ("Sonnet 4.6", "claude-sonnet-4-6"),
    ("Haiku 4.5", "claude-haiku-4-5"),
];

/// Como la llama `stardust login`. OpenCode no usa cuentas aquí, solo claves de API.
fn login_name(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::Claude => Some("claude"),
        Backend::Codex => Some("codex"),
        Backend::Antigravity => Some("agy"),
        Backend::Opencode => None,
    }
}

fn menu(width: f32) -> Div {
    floating()
        .key_context("Menu")
        .w(px(width))
        .occlude()
        .text_size(TEXT)
        .line_height(LINE)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .rounded(px(RADIUS_NODE_CARD))
}

/// Fila de un menú.
fn option(id: impl Into<ElementId>, active: bool, ready: bool) -> Stateful<Div> {
    row(id, active).text_color(if ready { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED })
}

pub(super) fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

pub(super) fn repo_error(repo: &Path) -> Option<&'static str> {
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
        let send = if sending {
            button("start", "Abriendo…", Look::Soft, false)
        } else {
            icon_button("start", "send", "Empezar", Look::Solid(COLOR_ACCENT_CERENKOV), ready)
        };
        let send = send.on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        div()
            .size_full()
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| match this.menu {
                Some(_) => this.close(window, cx),
                None => cx.propagate(),
            }))
            .when(self.menu.is_some(), |d| {
                // Los menús tapan el ratón: aquí solo llega lo de fuera.
                d.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close(window, cx)),
                )
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .text_size(TITLE)
            .line_height(px(20.))
            .child(svg().path("dust").size(px(36.)).text_color(COLOR_ACCENT_CERENKOV))
            .child(
                div()
                    .text_size(HEADLINE)
                    .line_height(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Nueva sesión"),
            )
            // El aviso cuelga de la caja: que aparezca no la mueve.
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        composer(self.input.clone(), Some(self.pickers(cx)), send).on_action(
                            cx.listener(|this, _: &Send, window, cx| this.send(window, cx)),
                        ),
                    )
                    .children(self.error.clone().filter(|_| self.menu.is_none()).map(|e| {
                        let close =
                            dismiss("dismiss-error").on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                cx.notify();
                            }));
                        let card = fault(&e).w_full().max_w(px(TEXT_W)).child(close);
                        div()
                            .absolute()
                            .top_full()
                            .w_full()
                            .px_6()
                            .flex()
                            .justify_center()
                            .child(card)
                    })),
            )
    }
}
