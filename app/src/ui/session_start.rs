use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight,
    SharedString, Stateful, Window, anchored, deferred, div, prelude::*, px,
};
use stardust_core::{
    Backend, Engine, Failure, Place, Project, ProjectId, Worktree, WorktreeId, protocol::ModelInfo,
};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, OpenSignIn, accounts, act,
    effort::trail,
    folder_picker::{FolderPicker, Picked},
    input::TextInput,
    session::{Send, TEXT_W, composer},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Create, Model, Offer, View},
    settings::Settings,
    text::{Live, effort_label, explain, live},
    theme::*,
};

const MAX_RECENT: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Repo,
    Branch,
    Agent,
}

pub struct SessionStart {
    model: Entity<Model>,
    input: Entity<TextInput>,
    project: Option<ProjectId>,
    worktree: Option<WorktreeId>,
    repo: String,
    base: Option<String>,
    new_worktree: bool,
    path: Entity<TextInput>,
    picker: Entity<FolderPicker>,
    backend: Backend,
    model_name: String,
    effort: Option<String>,
    typed: Entity<TextInput>,
    typing: bool,
    menu_focus: FocusHandle,
    recent: Vec<String>,
    menu: Option<Menu>,
    shown: Backend,
    older: bool,
    error: Option<Live>,
}

impl SessionStart {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::STATUS | Changes::PROJECTS | Changes::SESSIONS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::STATUS) {
                this.read_branches(cx);
            }
            let entered =
                changes.intersects(Changes::VIEW) && model.read(cx).view == View::NewSession;
            let connected = changes.intersects(Changes::STATUS) && this.backend == Backend::Claude;
            let known = matches!(model.read(cx).models.get(&this.backend), Some(Offer::Ready(_)));
            if (entered || connected) && !known && this.problem(this.backend, cx).is_none() {
                let backend = this.backend;
                act(&model, cx, |m| m.read_models(backend));
            }
            if changes.intersects(Changes::SESSIONS) {
                this.split_old_name(cx);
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
                    act(&model, cx, |m| m.starting = Create::Idle);
                }
                Create::Idle | Create::Sending => {}
            }
            cx.notify();
        })
        .detach();
        let Settings { recent, repo: last, project, engine, .. } = Settings::load();
        let recent = if recent.is_empty() && !last.is_empty() { vec![last] } else { recent };
        let repo = recent.first().cloned().unwrap_or_default();
        let path = cx.new(|cx| TextInput::new(|| t!(start.other_folder), 1, cx));
        let picker = cx.new(|cx| FolderPicker::new(None, path.clone(), cx));
        cx.subscribe_in(&picker, window, |this, _, _: &Picked, window, cx| {
            this.confirm(window, cx)
        })
        .detach();
        let input = cx.new(|cx| TextInput::new(|| t!(start.placeholder), 10, cx).bare());
        let typed = cx.new(|cx| TextInput::new(|| t!(start.model_name), 1, cx).bare());
        let Engine { backend, model: model_name, effort } = engine;
        let model_name = model_name.unwrap_or_default();
        Self {
            model,
            input,
            project,
            worktree: None,
            repo,
            base: None,
            new_worktree: false,
            backend,
            model_name,
            effort,
            typed,
            typing: false,
            menu_focus: cx.focus_handle(),
            path,
            picker,
            recent,
            menu: None,
            shown: backend,
            older: false,
            error: None,
        }
    }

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
        (self.worktree, self.new_worktree) = (None, false);
        let defaults = self.project(cx).and_then(|p| p.defaults.engine.clone());
        if let Some(engine) = defaults {
            (self.backend, self.effort) = (engine.backend, engine.effort);
            self.model_name = engine.model.unwrap_or_default();
        }
        self.read_branches(cx);
        self.close(window, cx);
    }

    pub fn choose_worktree(
        &mut self,
        worktree: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.model.read(cx);
        if let Some(found) = worktree.and_then(|id| model.worktree(id)) {
            self.project = model.project_of(&found.repo);
            self.repo = found.repo.display().to_string();
            (self.base, self.error, self.new_worktree) = (None, None, false);
            self.worktree = match found.in_place {
                true => {
                    self.base = Some(found.branch.clone());
                    None
                }
                false => worktree,
            };
        }
        self.read_branches(cx);
        self.close(window, cx);
    }

    fn worktree<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Worktree> {
        self.model.read(cx).worktree(self.worktree?)
    }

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
        (self.menu, self.error) = (None, None);
        self.focus(window, cx);
        cx.notify();
    }

    fn choose_repo(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        (self.project, self.repo, self.base, self.error) = (None, path, None, None);
        (self.worktree, self.new_worktree) = (None, false);
        self.read_branches(cx);
        self.path.update(cx, |input, cx| input.set_text("", cx));
        self.close(window, cx);
    }

    fn choose_model(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem(self.shown, cx).is_none() {
            let known = self.offered(self.shown, cx).into_iter().find(|m| m.name == name);
            let kept = self.effort.take().filter(|_| self.backend == self.shown);
            self.effort = known.as_ref().and_then(|model| fitting(model, kept));
            (self.backend, self.model_name, self.error) = (self.shown, name, None);
            self.typing = false;
        }
        match self.levels(cx) {
            Some(_) => window.focus(&self.menu_focus, cx),
            None => self.close(window, cx),
        }
        cx.notify();
    }

    fn split_old_name(&mut self, cx: &mut Context<Self>) {
        if let Some(Offer::Ready(models)) = self.model.read(cx).models.get(&self.backend)
            && self.effort.is_none()
            && let Some((name, effort)) = split_effort(models, &self.model_name)
        {
            (self.model_name, self.effort) = (name, Some(effort));
        }
    }

    fn levels(&self, cx: &Context<Self>) -> Option<(Vec<String>, Option<usize>, Option<String>)> {
        let all = self.offered(self.backend, cx);
        let model = all.into_iter().find(|m| m.name == self.model_name)?;
        let used = self.effort.as_ref().or(model.default_effort.as_ref());
        let at = used.and_then(|used| model.efforts.iter().position(|effort| effort == used));
        (!model.efforts.is_empty()).then_some((model.efforts, at, model.default_effort))
    }

    fn step_effort(&mut self, up: bool, cx: &mut Context<Self>) {
        if let Some((levels, at, _)) = self.levels(cx) {
            let next = match (at, up) {
                (Some(at), true) => (at + 1).min(levels.len() - 1),
                (Some(at), false) => at.saturating_sub(1),
                (None, _) => 0,
            };
            self.effort = levels.into_iter().nth(next);
            cx.notify();
        }
    }

    fn efforts(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (levels, at, default) = self.levels(cx).filter(|_| self.shown == self.backend)?;
        let chosen = at.map(|at| levels[at].clone());
        let usual = chosen.is_some() && chosen == default;
        let name = chosen.map_or_else(|| t!(effort.title).into(), |effort| effort_label(&effort));
        let count = levels.len();
        let stops: Vec<_> = levels
            .into_iter()
            .enumerate()
            .map(|(ix, effort)| {
                let pick = move |this: &mut Self, cx: &mut Context<Self>| {
                    if this.effort.as_ref() != Some(&effort) {
                        this.effort = Some(effort.clone());
                        cx.notify();
                    }
                };
                let drag = pick.clone();
                div()
                    .id(("effort", ix))
                    .flex_1()
                    .h_full()
                    .cursor_pointer()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| pick(this, cx)),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(gpui::MouseButton::Left) {
                            drag(this, cx);
                        }
                    }))
            })
            .collect();
        let ends = |text: &'static str| muted().text_size(SMALL).child(text);
        let panel = div()
            .mt_1()
            .px_2p5()
            .pt_2p5()
            .pb_1p5()
            .border_t_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .when(usual, |d| d.child(ends(t!(effort.usual)))),
            )
            .child(trail(count, at, stops))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(ends(t!(effort.faster)))
                    .child(ends(t!(effort.smarter))),
            );
        Some(panel)
    }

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
            Some(e) => self.error = Some(live!(start.repository, error = e)),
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
        let engine = Engine::new(self.backend, name).with_effort(self.effort.as_deref());
        self.error = if let Some(problem) = self.problem(self.backend, cx) {
            Some(problem.into())
        } else if !engine.valid() {
            Some(live!(start.bad_model))
        } else {
            repo_error(&repo).map(|e| live!(start.repository, error = e))
        };
        if self.error.is_none() {
            let place = match &project {
                _ if self.worktree(cx).is_some() => {
                    Place::Worktree { worktree: self.worktree.take().expect("elegido") }
                }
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
            let new_worktree = std::mem::take(&mut self.new_worktree);
            act(&self.model, cx, |m| {
                if let Err(e) = settings.save() {
                    m.fail(live!(start.not_remembered, error = e));
                }
                m.start_session(place, base, new_worktree, engine, text)
            });
        }
        cx.notify();
    }

    fn problem(&self, backend: Backend, cx: &Context<Self>) -> Option<String> {
        let problem = explain(self.model.read(cx).problem(backend)?);
        let label = backend.label();
        Some(if problem.contains(label) { problem } else { format!("{label}: {problem}") })
    }

    fn offered(&self, backend: Backend, cx: &Context<Self>) -> Vec<ModelInfo> {
        let default =
            |model: ModelInfo| ModelInfo { label: t!(start.default_model).into(), ..model };
        let mut all = vec![];
        if let Some(Offer::Ready(models)) = self.model.read(cx).models.get(&backend) {
            all.extend(models.iter().cloned());
        }
        match all.iter().position(|m| m.name.is_empty()) {
            Some(at) => {
                let model = all.remove(at);
                all.insert(0, default(model));
            }
            None => all.insert(0, default(ModelInfo::new("", "", false))),
        }
        let known = all.iter().any(|m| m.name == self.model_name);
        if backend == self.backend && !known {
            all.insert(1, ModelInfo::new(&self.model_name, &self.model_name, false));
        }
        all
    }

    fn chosen(&self, model: &ModelInfo) -> bool {
        self.backend == self.shown && self.model_name == model.name
    }

    pub fn read_models(&self, cx: &mut Context<Self>) {
        let backend = self.shown;
        if self.problem(backend, cx).is_none() {
            act(&self.model, cx, |m| m.read_models(backend));
        }
    }

    fn describe(&self, problem: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let parts = problem.split('`').enumerate().map(|(ix, part)| {
            if ix % 2 == 0 {
                let part = part.trim_start_matches(['.', ',', ' ']).trim_end();
                let mut chars = part.chars();
                let first = chars.next()?.to_uppercase();
                let text = format!("{first}{}", chars.as_str());
                return Some(div().text_color(COLOR_TEXT_PRIMARY).child(text).into_any_element());
            }
            let command = part.to_owned();
            let copy = icon_button("copy", "copy", t!(start.copy), Look::Ghost, true).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    act(&this.model, cx, |m| m.inform(live!(start.order_copied)));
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
                .child(div().flex_1().min_w_0().child(e.to_string()))
        });
        let other = div().pt_1p5().child(self.picker.clone()).children(error);
        let list = div().id("projects").max_h(px(204.)).overflow_y_scroll().flex().flex_col();
        menu(420.)
            .p_1p5()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!projects.is_empty(), |d| {
                d.child(label(t!(nav.projects))).child(list.gap_0p5().children(projects))
            })
            .child(label(t!(start.no_project)))
            .children(rows)
            .child(other)
    }

    fn branches(&self, cx: &mut Context<Self>) -> Div {
        let small = || muted().px_2p5().text_size(SMALL);
        let menu = menu(420.).track_focus(&self.menu_focus).p_1p5().flex().flex_col().gap_0p5();
        let Some(found) = &self.model.read(cx).branches else { return menu };
        let apart = self.new_worktree;
        let chosen = self.base.clone().or(found.current.clone());
        let chosen = chosen.filter(|_| self.worktree(cx).is_none());
        let model = self.model.read(cx);
        let repo = self.project(cx).map_or(Path::new(&self.repo), |p| &p.repo);
        let free = |w: &&Worktree| !w.in_place && w.can_enter().is_ok();
        let worktrees = model.worktrees_of(repo).filter(free).map(|worktree| {
            let id = worktree.id;
            let chosen = self.worktree == Some(id);
            let (state, color) = worktree_look(worktree);
            option(("worktree", id.0), chosen, true)
                .flex_none()
                .child(glyph("folder", 15., COLOR_TEXT_MUTED))
                .child(div().flex_1().min_w_0().truncate().child(worktree.branch.clone()))
                .children(files(worktree.diff).map(|f| small().px_0().child(f)))
                .child(div().flex_none().text_size(SMALL).text_color(color).child(state))
                .when(chosen, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_worktree(Some(id), window, cx)
                }))
        });
        let worktrees = worktrees.collect::<Vec<_>>();
        let rows = found.list.iter().map(|branch| {
            let name = branch.name.clone();
            let chosen = chosen.as_ref() == Some(&name);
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
                    (this.base, this.worktree) = (Some(name.clone()), None);
                    this.close(window, cx);
                }))
        });
        let list = div().id("branches").max_h(px(238.)).overflow_y_scroll().flex().flex_col();
        menu.child(small().pt_1p5().pb_1().child(t!(start.from_branch)))
            .children(found.note.clone().map(|n| small().pb_1p5().child(n.to_string())))
            .child(list.gap_0p5().children(rows.collect::<Vec<_>>()))
            .when(!worktrees.is_empty(), |d| {
                let list = div().id("worktrees").max_h(px(136.)).overflow_y_scroll();
                d.child(small().pt_1p5().pb_1().child(t!(start.in_worktree)))
                    .child(list.flex().flex_col().gap_0p5().children(worktrees))
            })
            .child(
                option("new-worktree", apart, true)
                    .mt_1()
                    .child(glyph("folder", 15., COLOR_TEXT_MUTED))
                    .child(div().flex_1().child(t!(start.new_worktree)))
                    .when(apart, |d| d.child(glyph("check", 16., COLOR_ACCENT_CERENKOV)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        (this.new_worktree, this.worktree) = (!this.new_worktree, None);
                        cx.notify();
                    })),
            )
            .child(small().pt_1p5().pb_1().child(match apart {
                true => t!(start.worktree_note),
                false => t!(start.branch_note),
            }))
    }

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
        let problem = self.model.read(cx).problem(self.shown);
        let signed_out = problem.is_some_and(Failure::needs_sign_in);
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
                                .child(t!(start.not_ready, tool = self.shown.label())),
                        ),
                )
                .map(|d| match accounts::tool(self.shown) {
                    Some(_) if signed_out => d.child(t!(sign_in.needed)),
                    _ => d.children(self.describe(&problem, cx)),
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .children(accounts::tool(self.shown).filter(|_| signed_out).map(|_| {
                            let look = Look::Solid(COLOR_ACCENT_CERENKOV);
                            button("login", t!(account.login), look, true).on_click(cx.listener(
                                |this, _, window, cx| {
                                    window.dispatch_action(Box::new(OpenSignIn(this.shown)), cx);
                                    this.menu = None;
                                    cx.notify();
                                },
                            ))
                        }))
                        .child(
                            button("recheck", t!(start.check_again), Look::Soft, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    act(&this.model, cx, Model::read_backends);
                                    this.read_models(cx);
                                }),
                            ),
                        ),
                ),
            None => {
                let models = self.offered(self.shown, cx);
                let has_older = models.iter().any(|m| m.older);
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
                    Some(Offer::Reading) => Some(t!(start.reading_models).to_owned()),
                    Some(Offer::Failed(e)) => Some(t!(start.models_failed, error = e)),
                    _ => None,
                };
                let note = note.map(|n| muted().px_2p5().py_1p5().text_size(SMALL).child(n));
                let (text, icon) = match self.older {
                    true => (t!(start.show_less), "chevron-up"),
                    false => (t!(start.show_more), "chevron"),
                };
                let small = |id, text| button(id, text, Look::Ghost, true).text_size(SMALL).px_2();
                let more = small("older", text).child(glyph(icon, 12., COLOR_TEXT_MUTED)).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.older = !this.older;
                        cx.notify();
                    }),
                );
                let other = small("other", t!(start.other_model)).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.typing = true;
                        window.focus(&this.typed.focus_handle(cx), cx);
                        cx.notify();
                    },
                ));
                let foot = div().h(px(38.)).flex_none().flex().items_center();
                let foot = match self.typing {
                    true => foot
                        .pl_2p5()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(self.typed.clone()))
                        .child(
                            icon_button("use", "check", t!(start.use_model), Look::Ghost, true)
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
                    .children(self.efforts(cx))
            }
        };
        let side = |d: Div| d.p_1p5().flex().flex_col().gap_0p5();
        menu(540.)
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if this.typing || this.shown != this.backend {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "left" => this.step_effort(false, cx),
                    "right" => this.step_effort(true, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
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
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.open(which, window, cx)));
        div().relative().min_w_0().child(chip).children(list.map(|list| {
            let list = list
                .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)));
            let list = anchored().snap_to_window_with_margin(px(12.)).child(list);
            div().absolute().top(px(38.)).left_0().child(deferred(list))
        }))
    }

    fn pickers(&self, cx: &mut Context<Self>) -> AnyElement {
        let folder = self.repo.rsplit('/').next();
        let repo = match (self.project(cx), folder) {
            (Some(project), _) => project.name.clone(),
            (_, Some(name)) if !name.is_empty() => name.to_owned(),
            _ => t!(start.choose_project).into(),
        };
        let current = self.model.read(cx).branches.as_ref().and_then(|b| b.current.clone());
        let current = self.worktree(cx).map(|w| w.branch.clone()).or(current);
        let branch = self.place(cx).map(|_| self.base.clone().or(current));
        let branch = branch.map(|b| b.unwrap_or_else(|| t!(start.branch).into()));
        let branch = branch.map(|branch| match self.new_worktree {
            true => t!(start.branch_apart, branch = branch),
            false => branch,
        });
        let known = self.offered(self.backend, cx);
        let model = known.iter().find(|m| m.name == self.model_name);
        let model = model.map_or(self.model_name.as_str(), |m| &m.label);
        let agent = match self.model_name.as_str() {
            "" => self.backend.label().to_owned(),
            _ => format!("{} · {model}", self.backend.label()),
        };
        let effort = self.levels(cx).and_then(|(levels, at, _)| Some(effort_label(&levels[at?])));
        let agent = effort.map_or(agent.clone(), |effort| format!("{agent} · {effort}"));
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

fn fitting(model: &ModelInfo, kept: Option<String>) -> Option<String> {
    kept.filter(|effort| model.efforts.contains(effort)).or_else(|| model.default_effort.clone())
}

fn split_effort(models: &[ModelInfo], name: &str) -> Option<(String, String)> {
    if models.iter().any(|model| model.name == name) {
        return None;
    }
    let (base, effort) = name.rsplit_once('-')?;
    let model = models.iter().find(|model| model.name == base)?;
    model.efforts.iter().any(|e| e == effort).then(|| (base.into(), effort.into()))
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

fn option(id: impl Into<ElementId>, active: bool, ready: bool) -> Stateful<Div> {
    row(id, active).text_color(if ready { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED })
}

pub(super) fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        (None, Some(home)) if path == "~" => home,
        _ => path.into(),
    }
}

pub(super) fn repo_error(repo: &Path) -> Option<Live> {
    if !repo.is_absolute() {
        Some(live!(folder.not_absolute))
    } else if !repo.is_dir() {
        Some(live!(folder.missing))
    } else if !repo.join(".git").exists() {
        Some(live!(folder.not_a_repository))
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
            button("start", t!(start.opening), Look::Soft, false)
        } else {
            icon_button("start", "send", t!(start.start), Look::Solid(COLOR_ACCENT_CERENKOV), ready)
        };
        let send = send.on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        div()
            .size_full()
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| match this.menu {
                Some(_) => this.close(window, cx),
                None => cx.propagate(),
            }))
            .when(self.menu.is_some(), |d| {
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
            .child(brand(36.))
            .child(
                div()
                    .text_size(HEADLINE)
                    .line_height(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!(nav.new_session)),
            )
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
                        let card = fault(&e.to_string()).w_full().max_w(px(TEXT_W)).child(close);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn neon() -> ModelInfo {
        ModelInfo {
            efforts: ["low", "high"].map(Into::into).into(),
            default_effort: Some("high".into()),
            ..ModelInfo::new("gemini-4-neon", "Gemini 4 Neon", false)
        }
    }

    #[test]
    fn an_effort_is_kept_only_if_the_model_has_it() {
        let fitting = |kept: Option<&str>| fitting(&neon(), kept.map(Into::into));
        assert_eq!(fitting(Some("low")).as_deref(), Some("low"));
        assert_eq!(fitting(Some("max")).as_deref(), Some("high"));
        assert_eq!(fitting(None).as_deref(), Some("high"));
    }

    #[test]
    fn names_saved_with_their_effort_are_split() {
        let split = |name| split_effort(&[neon()], name);
        assert_eq!(split("gemini-4-neon-low"), Some(("gemini-4-neon".into(), "low".into())));
        assert_eq!(split("gemini-4-neon"), None);
        assert_eq!(split("gemini-4-neon-max"), None);
        assert_eq!(split("otro-low"), None);
    }
}
