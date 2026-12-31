use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, MouseButton, Role,
    ScrollStrategy, SharedString, Stateful, UniformListScrollHandle, Window, div, prelude::*,
    uniform_list,
};
use stardust_core::{Backend, Project, ProjectId};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, NewProject, SelectDown, SelectUp,
    explorer::{PageDown, PageUp, Refresh},
    finder::Finder,
    input::{Changed, TextInput},
    shell::center_width,
    widgets::*,
};
use crate::{
    files::Root,
    fuzzy,
    git::State,
    model::{Changes, Model},
    scale::{Part, keep},
    text::{NAME_CHARS, clean},
    theme::*,
};

const WIDTH: f32 = 680.;
const NARROW: f32 = 560.;
const SHORT: f32 = 560.;
const ROW_H: f32 = 58.;
const EDGE: f32 = 14.;
const BRANCH_W: f32 = 110.;
const CHANGES_W: f32 = 84.;
const PAGE: isize = 8;
pub const READERS: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wanted {
    #[default]
    Files,
    File,
    Text,
    Replace,
    Window,
}

pub struct Chosen {
    pub root: Root,
    pub wanted: Wanted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    Here { branch: Option<String>, changed: usize },
    Missing,
    NoGit,
    Unknown(String),
}

impl Seen {
    fn read(folder: &Path) -> Self {
        if fs::metadata(folder).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Self::Missing;
        }
        match State::read(folder, None) {
            Ok(state) => Self::Here { changed: state.changed(), branch: state.branch },
            Err(reason) if reason.contains("not a git repository") => Self::NoGit,
            Err(reason) => Self::Unknown(reason),
        }
    }

    fn trouble(&self) -> Option<&'static str> {
        match self {
            Self::Here { .. } => None,
            Self::Missing => Some(t!(explorer.no_folder)),
            Self::NoGit => Some(t!(explorer.not_git)),
            Self::Unknown(_) => Some(t!(explorer.unknown)),
        }
    }
}

pub struct ProjectList {
    model: Entity<Model>,
    query: Entity<TextInput>,
    add: FocusHandle,
    wanted: Wanted,
    matches: Vec<ProjectId>,
    picked: Option<ProjectId>,
    seen: HashMap<PathBuf, Seen>,
    asked: HashSet<PathBuf>,
    queue: VecDeque<PathBuf>,
    reading: usize,
    shown: bool,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<Chosen> for ProjectList {}

impl ProjectList {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(explorer.find_project), 1, cx).bare());
        cx.subscribe(&query, |this, _, _: &Changed, cx| {
            if this.shown {
                this.picked = None;
                this.filter(cx);
            }
        })
        .detach();
        cx.subscribe(&model, |this, _, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                this.look(cx);
            }
            if this.shown && changes.intersects(Changes::PROJECTS | Changes::SESSIONS) {
                this.filter(cx);
            }
        })
        .detach();
        Self {
            model,
            query,
            add: cx.focus_handle().tab_stop(true),
            wanted: Wanted::default(),
            matches: vec![],
            picked: None,
            seen: HashMap::new(),
            asked: HashSet::new(),
            queue: VecDeque::new(),
            reading: 0,
            shown: false,
            scroll: keep(UniformListScrollHandle::new(), Part::Interface, cx),
        }
    }

    pub fn ask(&mut self, wanted: Wanted, cx: &mut Context<Self>) {
        self.wanted = wanted;
        if !self.shown {
            self.picked = None;
        }
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.asked.clear();
        self.queue.clear();
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let shown = self.model.read(cx).is_choosing();
        if std::mem::replace(&mut self.shown, shown) == shown {
            return;
        }
        self.refresh(cx);
        if shown {
            self.filter(cx);
        } else if !self.query.read(cx).text().is_empty() {
            self.query.update(cx, |query, cx| query.set_text("", cx));
        }
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().trim().to_owned();
        let projects = &self.model.read(cx).projects;
        let named = fuzzy::filter(&query, projects.iter().map(|project| project.name.as_str()));
        let finder = Finder::new(&query);
        let placed = projects.iter().enumerate().filter(|(ix, project)| {
            let path = short_path(&project.repo);
            !named.contains(ix) && finder.as_ref().is_some_and(|f| !f.find(&path).is_empty())
        });
        let all = named.iter().copied().chain(placed.map(|(ix, _)| ix));
        self.matches = all.map(|ix| projects[ix].id).collect();
        self.scroll.scroll_to_item(self.at(), ScrollStrategy::Nearest);
        cx.notify();
    }

    fn at(&self) -> usize {
        let at = |id| self.matches.iter().position(|other| *other == id);
        self.picked.and_then(at).unwrap_or(0)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.matches.len().saturating_sub(1);
        let at = self.at().saturating_add_signed(by).min(last);
        self.picked = self.matches.get(at).copied();
        self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose(&mut self, at: usize, cx: &mut Context<Self>) {
        let id = self.matches.get(at).copied();
        let Some(project) = id.and_then(|id| self.model.read(cx).project(id)) else { return };
        let root = Root::new(&project.repo);
        self.picked = id;
        cx.emit(Chosen { root, wanted: std::mem::take(&mut self.wanted) });
        cx.notify();
    }

    fn want(&mut self, folder: &Path, cx: &mut Context<Self>) {
        if self.asked.insert(folder.to_owned()) {
            self.queue.push_back(folder.to_owned());
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        while self.reading < READERS {
            let Some(folder) = self.queue.pop_front() else { return };
            self.reading += 1;
            let look = folder.clone();
            let seen = cx.background_spawn(async move { Seen::read(&look) });
            cx.spawn(async move |this, cx| {
                let seen = seen.await;
                let _ = this.update(cx, |this, cx| {
                    this.reading -= 1;
                    this.seen.insert(folder, seen);
                    this.read(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    #[cfg(test)]
    pub fn listed(&self, cx: &App) -> (Vec<String>, usize) {
        let model = self.model.read(cx);
        let name = |id: &ProjectId| Some(model.project(*id)?.name.clone());
        (self.matches.iter().filter_map(name).collect(), self.at())
    }

    #[cfg(test)]
    pub fn seen(&self, folder: &Path) -> Option<Seen> {
        self.seen.get(folder).cloned()
    }

    #[cfg(test)]
    pub fn work(&self) -> (usize, usize) {
        (self.reading, self.queue.len())
    }

    fn is_empty(&self, cx: &App) -> bool {
        self.model.read(cx).projects.is_empty()
    }

    fn row(&self, at: usize, narrow: bool, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let model = self.model.read(cx);
        let project = model.project(self.matches[at])?;
        let picked = at == self.at();
        let mut backends: Vec<Backend> = vec![];
        let mut sessions = 0;
        for session in model.sessions_of(Some(project.id)) {
            sessions += 1;
            if !backends.contains(&session.engine.backend) {
                backends.push(session.engine.backend);
            }
        }
        let sessions = (sessions > 0).then(|| t!(common.sessions, n = sessions));
        let seen = self.seen.get(&project.repo);
        let label = SharedString::from(told(project, sessions.as_deref(), seen));
        let color = if picked { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let tile = div()
            .flex_none()
            .size(px(34.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(if picked { fade(COLOR_ACCENT_CERENKOV, 0.14) } else { veil(0.07) })
            .child(glyph("folder", 17., color));
        let name = div()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(clean(&project.name, NAME_CHARS));
        let path = muted()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_start()
            .text_size(SMALL)
            .child(clean(&short_path(&project.repo), 4 * NAME_CHARS));
        let sessions = sessions.map(|sessions| {
            muted()
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(SMALL)
                .children(backends.into_iter().map(|backend| logo(backend, 13.)))
                .child(sessions)
        });
        Some(
            div()
                .id(at)
                .role(Role::ListBoxOption)
                .aria_label(label)
                .aria_selected(picked)
                .aria_position_in_set(at + 1)
                .aria_size_of_set(self.matches.len())
                .when(picked, |d| d.aria_active_descendant())
                .h(px(ROW_H))
                .w_full()
                .px(px(EDGE))
                .flex()
                .items_center()
                .gap(px(EDGE))
                .rounded(px(RADIUS_NODE_CARD))
                .cursor_pointer()
                .when(picked, |d| d.bg(veil(0.11)))
                .when(!picked, |d| d.hover(|s| s.bg(veil(0.05))))
                .on_click(cx.listener(move |this, _, _, cx| this.choose(at, cx)))
                .child(tile)
                .child(div().flex_1().min_w_0().child(name).child(path))
                .child(state(sessions, seen, narrow)),
        )
    }

    fn finder(&self) -> Div {
        div()
            .flex_none()
            .mb_3()
            .h(px(38.))
            .px(px(EDGE))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(COLOR_SURFACE_VOID)
            .child(glyph("search", 14., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().child(self.query.clone()))
    }

    fn list(&self, narrow: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let whole = div().id("projects").flex_1().min_h_0().pb_3();
        if self.matches.is_empty() {
            let none = muted().px(px(EDGE)).py_2().child(t!(explorer.no_project));
            return whole.child(none);
        }
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            let seen = this.matches.get(range.clone()).unwrap_or_default().iter();
            let model = this.model.read(cx);
            let seen = seen.filter_map(|id| Some(model.project(*id)?.repo.clone()));
            for folder in seen.collect::<Vec<_>>() {
                this.want(&folder, cx);
            }
            range.filter_map(|at| this.row(at, narrow, cx)).collect()
        });
        let rows = uniform_list("project-rows", self.matches.len(), rows);
        whole
            .role(Role::ListBox)
            .aria_label(t!(nav.projects))
            .child(rows.track_scroll(&self.scroll).size_full())
    }

    fn nothing(&self, cx: &Context<Self>) -> Div {
        let whole = div().px(px(EDGE)).flex().flex_col().items_start().gap_4();
        if self.model.read(cx).system.is_none() {
            return whole.child(muted().child(t!(explorer.reading)));
        }
        let add = button("add-project", "", Look::Soft, true)
            .track_focus(&self.add)
            .aria_label(t!(nav.new_project))
            .child(glyph("plus", 15., COLOR_ACCENT_CERENKOV))
            .child(t!(nav.new_project))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx));
        whole.child(muted().child(t!(explorer.no_projects))).child(add)
    }
}

fn told(project: &Project, sessions: Option<&str>, seen: Option<&Seen>) -> String {
    let mut parts = vec![clean(&project.name, NAME_CHARS), short_path(&project.repo)];
    parts.extend(sessions.map(str::to_owned));
    if let Some(Seen::Here { branch, changed }) = seen {
        parts.extend(branch.clone());
        parts.extend((*changed > 0).then(|| t!(explorer.changes, n = *changed)));
    }
    parts.extend(seen.and_then(Seen::trouble).map(str::to_owned));
    parts.join(", ")
}

fn state(sessions: Option<Div>, seen: Option<&Seen>, narrow: bool) -> Div {
    let small = || div().flex_none().text_size(SMALL);
    let (branch, changed) = match seen {
        Some(Seen::Here { branch, changed }) => (branch.as_ref(), *changed),
        _ => (None, 0),
    };
    let branch = branch.map(|branch| {
        let branch = SharedString::from(clean(branch, NAME_CHARS));
        let about = branch.clone();
        muted()
            .id("branch")
            .max_w_full()
            .flex()
            .items_center()
            .gap_1p5()
            .tooltip(move |_, cx| tip_view(about.clone(), cx))
            .child(glyph("branch", 13., COLOR_TEXT_MUTED))
            .child(div().min_w_0().truncate().child(branch))
    });
    let changed = (changed > 0).then(|| {
        let text = t!(explorer.changes, n = changed);
        div().flex_none().text_color(COLOR_SEMANTIC_CHECKPOINT).child(text)
    });
    let trouble = seen.and_then(|seen| {
        let why = match seen {
            Seen::Unknown(reason) => {
                Some(t!(explorer.no_git, reason = clean(reason, NAME_CHARS)).into())
            }
            _ => None,
        };
        let text = div().truncate().text_color(COLOR_SEMANTIC_CHECKPOINT).child(seen.trouble()?);
        Some(text.id("trouble").when_some(why, |d, why: SharedString| {
            d.tooltip(move |_, cx| tip_view(why.clone(), cx))
        }))
    });
    if narrow {
        let line = || div().h(px(LINE_PX)).flex().items_center().justify_end().gap_2();
        let first = line().children(branch).children(trouble);
        return small()
            .w(px(BRANCH_W + CHANGES_W))
            .child(first)
            .child(line().children(sessions).children(changed));
    }
    let place = small().flex().items_center().w(px(BRANCH_W + CHANGES_W));
    let place = match trouble {
        Some(trouble) => place.justify_end().child(trouble),
        None => place
            .child(div().w(px(BRANCH_W)).flex_none().children(branch))
            .child(div().flex_1().min_w_0().flex().justify_end().children(changed)),
    };
    div().flex_none().flex().items_center().gap(px(EDGE)).children(sessions).child(place)
}

impl Focusable for ProjectList {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.is_empty(cx) {
            true => self.add.clone(),
            false => self.query.focus_handle(cx),
        }
    }
}

impl Render for ProjectList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = center_width(window) < NARROW;
        let short = units(window.viewport_size().height) < SHORT;
        let empty = self.is_empty(cx);
        let what = match self.wanted {
            Wanted::Files => t!(explorer.choose),
            Wanted::File => t!(explorer.choose_for_file),
            Wanted::Text => t!(explorer.choose_for_text),
            Wanted::Replace => t!(explorer.choose_for_replacing),
            Wanted::Window => t!(explorer.choose_for_window),
        };
        let title = div()
            .flex_none()
            .mx(px(EDGE))
            .mb(px(18.))
            .child(
                div()
                    .mb_1()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!(nav.files)),
            )
            .when(!empty, |d| d.child(muted().child(what)));
        let page =
            div().w_full().max_w(px(WIDTH)).h_full().flex().flex_col().child(title).map(|d| {
                match empty {
                    true => d.child(self.nothing(cx)),
                    false => d.child(self.finder()).child(self.list(narrow, cx)),
                }
            });
        div()
            .key_context("Projects")
            .size_full()
            .px_4()
            .pt(px(if short { 24. } else { 64. }))
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle(cx), cx);
                    window.prevent_default();
                }),
            )
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| match this.is_empty(cx) {
                true if this.add.is_focused(window) => {
                    window.dispatch_action(Box::new(NewProject), cx);
                }
                true => {}
                false => this.choose(this.at(), cx),
            }))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                match this.query.read(cx).text().is_empty() {
                    true => cx.propagate(),
                    false => this.query.update(cx, |query, cx| query.set_text("", cx)),
                }
            }))
            .child(page)
    }
}
