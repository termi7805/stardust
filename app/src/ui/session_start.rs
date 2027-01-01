use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Focusable, FontWeight, SharedString, Window,
    anchored, deferred, div, prelude::*,
};
use stardust_core::{
    Engine, Failure, PermissionMode, Place, Project, ProjectId, Worktree, WorktreeId,
};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, act,
    commands::{self, Asked, CommandMenu, Own},
    composer::{Send, composer},
    conversation::TEXT_W,
    engine::{self, EngineEvent, EnginePicker},
    folder_picker::{FolderPicker, Picked},
    input::TextInput,
    modes::{self, ModeEvent, ModePicker, Side},
    shell::center_width,
    tray::{Tray, drops},
    watch,
    widgets::*,
};
use crate::{
    attach::{Files, Message},
    fixes::to_add,
    model::{Changes, Create, Model},
    settings::Settings,
    text::{Live, live},
    theme::*,
};

const MAX_RECENT: usize = 5;
const NARROW: f32 = 700.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Repo,
    Branch,
}

pub struct SessionStart {
    model: Entity<Model>,
    input: Entity<TextInput>,
    tray: Entity<Tray>,
    commands: Entity<CommandMenu>,
    project: Option<ProjectId>,
    worktree: Option<WorktreeId>,
    repo: String,
    base: Option<String>,
    new_worktree: bool,
    path: Entity<TextInput>,
    picker: Entity<FolderPicker>,
    engine: Entity<EnginePicker>,
    mode: Entity<ModePicker>,
    menu_focus: FocusHandle,
    recent: Vec<String>,
    menu: Option<Menu>,
    error: Option<Live>,
    jailed: Option<Failure>,
}

impl SessionStart {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::STATUS | Changes::PROJECTS | Changes::SESSIONS, cx);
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
                    this.tray.update(cx, |tray, cx| tray.set(Files::default(), cx));
                    this.mode.update(cx, |mode, cx| mode.set(None, cx));
                    act(&model, cx, |m| m.starting = Create::Idle);
                }
                Create::Failed(e) => {
                    let failure = act(&model, cx, |m| m.unstarted.take());
                    this.jailed =
                        failure.filter(|f| f.is_sandbox_error() && model.read(cx).has_sandbox());
                    this.error = this.jailed.is_none().then_some(e);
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
        let input =
            cx.new(|cx| TextInput::new(|| t!(start.placeholder), 10, cx).bare().with_files());
        let tray = cx.new(|cx| Tray::new(model.clone(), &input, cx));
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        let owned = &[Own::Model, Own::Effort];
        let commands = cx.new(|cx| CommandMenu::new(model.clone(), input.clone(), owned, cx));
        cx.subscribe_in(&commands, window, |this, _, asked: &Asked, window, cx| {
            this.run(asked.0, &asked.1, window, cx);
        })
        .detach();
        let engine = cx.new(|cx| EnginePicker::new(model.clone(), engine, cx));
        cx.subscribe_in(&engine, window, |this, _, event, window, cx| {
            (this.error, this.jailed) = (None, None);
            match event {
                EngineEvent::Opened => {
                    this.menu = None;
                    this.mode.update(cx, |mode, cx| mode.hide(cx));
                }
                EngineEvent::Chosen => {}
                EngineEvent::Closed => this.focus(window, cx),
            }
            cx.notify();
        })
        .detach();
        let mode = cx.new(|cx| ModePicker::new(model.clone(), Side::Below, cx));
        cx.subscribe_in(&mode, window, |this, _, event, window, cx| {
            (this.error, this.jailed) = (None, None);
            match event {
                ModeEvent::Opened => {
                    this.menu = None;
                    this.engine.update(cx, |picker, cx| picker.hide(cx));
                }
                ModeEvent::Closed => this.focus(window, cx),
            }
            cx.notify();
        })
        .detach();
        Self {
            model,
            input,
            tray,
            commands,
            project,
            worktree: None,
            repo,
            base: None,
            new_worktree: false,
            engine,
            mode,
            menu_focus: cx.focus_handle(),
            path,
            picker,
            recent,
            menu: None,
            error: None,
            jailed: None,
        }
    }

    pub fn attach(&self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let repo = self.repo(cx);
        self.tray.update(cx, |tray, cx| tray.add(paths, Some(&repo), cx));
    }

    pub fn write(&self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let text = to_add(input.text(), text);
            if !text.is_empty() {
                input.add_paragraph(&text, cx);
            }
        });
    }

    fn project<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Project> {
        self.model.read(cx).project(self.project?)
    }

    fn repo(&self, cx: &Context<Self>) -> PathBuf {
        self.project(cx).map_or_else(|| PathBuf::from(&self.repo), |p| p.repo.clone())
    }

    pub fn choose_project(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.project, self.base, self.error) = (Some(project), None, None);
        (self.worktree, self.new_worktree) = (None, false);
        self.mode.update(cx, |mode, cx| mode.set(None, cx));
        let defaults = self.project(cx).and_then(|p| p.defaults.engine.clone());
        if let Some(engine) = defaults {
            self.engine.update(cx, |picker, cx| picker.set(engine, cx));
        }
        self.read_branches(cx);
        self.close(window, cx);
    }

    #[cfg(test)]
    pub fn draft(&self, cx: &gpui::App) -> ((String, Vec<PathBuf>), FocusHandle) {
        let text = self.input.read(cx).text().to_owned();
        ((text, self.tray.read(cx).files().paths()), self.input.focus_handle(cx))
    }

    #[cfg(test)]
    pub fn place_name(&self, cx: &gpui::App) -> Option<String> {
        Some(self.model.read(cx).project(self.project?)?.name.clone())
    }

    pub fn go_to(&mut self, repo: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.model.read(cx).project_of(repo);
        match project {
            _ if self.project == project && self.repo(cx) == repo => self.enter(window, cx),
            Some(id) => self.choose_project(id, window, cx),
            None => self.choose_repo(repo.display().to_string(), window, cx),
        }
    }

    pub fn choose_worktree(
        &mut self,
        place: Option<(WorktreeId, Option<Engine>)>,
        mode: Option<PermissionMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (worktree, engine) = place.unzip();
        self.mode.update(cx, |picker, cx| picker.set(mode, cx));
        if let Some(engine) = engine.flatten() {
            self.engine.update(cx, |picker, cx| picker.set(engine, cx));
        }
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
        (self.menu, self.error, self.jailed) = (Some(menu), None, None);
        self.engine.update(cx, |picker, cx| picker.hide(cx));
        self.mode.update(cx, |picker, cx| picker.hide(cx));
        if menu == Menu::Branch {
            self.read_branches(cx);
        }
        let focus = match menu {
            Menu::Repo => self.path.focus_handle(cx),
            Menu::Branch => self.menu_focus.clone(),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.menu, self.error, self.jailed) = (None, None, None);
        self.focus(window, cx);
        cx.notify();
    }

    fn choose_repo(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        (self.project, self.repo, self.base, self.error) = (None, path, None, None);
        (self.worktree, self.new_worktree) = (None, false);
        self.mode.update(cx, |mode, cx| mode.set(None, cx));
        self.read_branches(cx);
        self.path.update(cx, |input, cx| input.set_text("", cx));
        self.close(window, cx);
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if let Some((own, rest)) = Own::typed(&text) {
            return self.run(own, rest, window, cx);
        }
        let model = self.model.read(cx);
        let files = self.tray.read(cx).files().clone();
        if (text.is_empty() && files.is_empty())
            || !model.online()
            || model.starting == Create::Sending
        {
            return;
        }
        let project = self.project(cx).cloned();
        if project.is_none() && self.repo.is_empty() {
            self.menu = None;
            return self.open(Menu::Repo, window, cx);
        }
        let repo = project.as_ref().map_or_else(|| PathBuf::from(&self.repo), |p| p.repo.clone());
        let picker = self.engine.read(cx);
        let engine = picker.engine();
        self.error = if let Some(problem) = picker.trouble(cx) {
            Some(problem.into())
        } else if !engine.valid() {
            Some(live!(start.bad_model))
        } else {
            repo_error(&repo).map(|e| live!(start.repository, error = e))
        };
        self.follow_mode(cx);
        let mode = self.mode.read(cx);
        let refused = mode.refusal(mode.now(cx), cx).filter(|_| self.error.is_none());
        let mode = mode.own();
        self.jailed = refused.clone().filter(Failure::is_sandbox_error);
        if let Some(refused) = refused.filter(|_| self.jailed.is_none()) {
            self.error = Some(refused.into());
        }
        if self.error.is_none() && self.jailed.is_none() {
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
                m.start_session(place, base, new_worktree, engine, mode, Message { text, files })
            });
        }
        cx.notify();
    }

    fn run(&mut self, own: Own, rest: &str, window: &mut Window, cx: &mut Context<Self>) {
        match own {
            Own::Model | Own::Effort => {
                self.input.update(cx, |input, cx| input.rewrite(rest, cx));
                self.engine.update(cx, |picker, cx| picker.show(window, cx));
            }
            Own::Rename | Own::Clear => self.error = Some(live!(start.needs_session)),
        }
        cx.notify();
    }

    pub fn mode(&self) -> &Entity<ModePicker> {
        &self.mode
    }

    fn follow_mode(&self, cx: &mut Context<Self>) {
        let backend = self.engine.read(cx).engine().backend;
        let project = self.project(cx).map(|project| project.id);
        self.mode.update(cx, |mode, _| mode.start(backend, project));
    }

    pub fn read_models(&self, cx: &mut Context<Self>) {
        self.engine.update(cx, |picker, cx| picker.read_models(cx));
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
                    let mode = this.mode.read(cx).own();
                    this.choose_worktree(Some((id, None)), mode, window, cx)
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

    fn picker(&self, which: Menu, label: String, cx: &mut Context<Self>) -> Div {
        let open = self.menu == Some(which);
        let list = open.then(|| match which {
            Menu::Repo => self.repositories(cx),
            Menu::Branch => self.branches(cx),
        });
        let (id, icon) = match which {
            Menu::Repo => ("pick-repo", "folder"),
            Menu::Branch => ("pick-branch", "branch"),
        };
        let chip = chip(id, glyph(icon, 15., COLOR_TEXT_MUTED), label, open)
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
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(self.picker(Menu::Repo, repo, cx).ml(px(-6.)))
            .children(branch.map(|branch| self.picker(Menu::Branch, branch, cx)))
            .child(div().flex_1())
            .child(self.mode.clone())
            .child(self.engine.clone())
            .into_any_element()
    }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_mode(cx);
        self.mode.update(cx, |mode, _| mode.fit(center_width(window) < NARROW));
        let model = self.model.read(cx);
        let sending = model.starting == Create::Sending;
        let ready = model.online() && !sending;
        let send = if sending {
            button("start", t!(start.opening), Look::Soft, false)
        } else {
            icon_button("start", "send", t!(start.start), Look::Solid(COLOR_ACCENT_CERENKOV), ready)
        };
        let send = send.on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        let composer = composer((self.input.clone(), &self.tray), self.pickers(cx), send, cx)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)));
        let repo = self.repo(cx);
        let backend = self.engine.read(cx).engine().backend;
        let composer = commands::attach(&self.commands, (backend, &repo), composer, window, cx);
        let page = drops(&self.tray, Some(repo.clone()), div());
        modes::closing(&self.mode, engine::closing(&self.engine, page, cx), cx)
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
                    .child(composer)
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
                    }))
                    .children(self.jailed.as_ref().filter(|_| self.menu.is_none()).map(
                        |failure| {
                            let card = modes::jailed(failure).w_full().max_w(px(TEXT_W));
                            div()
                                .absolute()
                                .top_full()
                                .w_full()
                                .px_6()
                                .flex()
                                .justify_center()
                                .child(card)
                        },
                    )),
            )
    }
}
