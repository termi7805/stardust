mod attach_menu;
pub mod contents;
mod manage;

use std::{
    cell::Cell,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Action, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    MouseButton, MouseDownEvent, Pixels, Point, ScrollStrategy, SharedString, Stateful, Task,
    UniformListScrollHandle, Window, actions, canvas, div, prelude::*, uniform_list,
};
use stardust_core::{SessionId, Worktree, WorktreeStatus};
use stardust_texts::t;

use self::{
    contents::{Contents, Replaced},
    manage::Manage,
};
use super::{
    Confirm, Dismiss, FindFile, FindText, OpenInEditor, OpenWindow, SelectDown, SelectUp,
    context_menu::OpenMenu,
    desk::Desk,
    file_view::{
        FileView, OpenFile, Saved, Shown, Touched,
        findings::{color_of, sign_of, summary_of},
    },
    input::{Changed, Copy, Cut, Paste, SelectAll, TextInput},
    reviews::{About, Reviewed, Reviews, reviews, told},
    shortcuts::shortcut,
    supplies::{Downloads, Step, downloads},
    widgets::*,
};
use crate::{
    files::{Kind, Names, Reach, Root, Trouble},
    git::{Change, State},
    model::{Changes, Model},
    review::{self, Review},
    scale::{Part, keep},
    settings::Settings,
    supplies::megabytes,
    talk::Session,
    text::clean,
    theme::*,
    tree::{Tree, What, search},
};

const WIDTH: f32 = 284.;
const SHARE: f32 = 0.42;
const BESIDE: f32 = 120.;
const SHORT: f32 = 400.;
const HEADER: f32 = 138.;
const SMALLER: f32 = TYPOGRAPHY_BASE_SIZE_PX / TYPOGRAPHY_TITLE_SIZE_PX;
const ROW_H: f32 = 26.;
const INDENT: f32 = 14.;
const PAGE: isize = 20;
const NAME_CHARS: usize = 200;
const LOOK_EVERY: Duration = Duration::from_secs(3);
const REST: u32 = 10;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct OpenFolder {
    pub root: Root,
    pub path: PathBuf,
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct ShowInTree {
    pub root: Root,
    pub path: PathBuf,
}

pub struct Restaged;

impl EventEmitter<Restaged> for Explorer {}

actions!(explorer, [Rename, Discard, Enter, Leave, PageUp, PageDown, First, Last, Refresh]);

#[derive(Default)]
struct Search {
    names: Option<Arc<Names>>,
    hits: Vec<PathBuf>,
    picked: usize,
    running: Option<Task<()>>,
    again: bool,
    open: bool,
}

type Seen = Option<(WorktreeStatus, String, String)>;

pub struct Explorer {
    desk: Desk,
    files: Entity<FileView>,
    focus: FocusHandle,
    query: Entity<TextInput>,
    contents: Entity<Contents>,
    in_text: bool,
    root: Option<Root>,
    tree: Tree,
    branch: Option<String>,
    no_git: Option<String>,
    aim: Option<PathBuf>,
    missed: Option<(PathBuf, Trouble)>,
    search: Search,
    scroll: UniformListScrollHandle,
    shown: bool,
    awake: bool,
    seen: Seen,
    reading: Option<Task<()>>,
    again: bool,
    listing: Option<Task<()>>,
    waiting: Option<Task<()>>,
    spot: Rc<Cell<Point<Pixels>>>,
    manage: Manage,
    review: Option<Result<Arc<Review>, review::Trouble>>,
    reviews: Entity<Reviews>,
    session: Option<SessionId>,
    toured: usize,
    renew: bool,
    in_code: bool,
    in_tree: bool,
    downloads: Entity<Downloads>,
    downloaded: usize,
}

struct Place {
    name: String,
    session: Option<String>,
    what: String,
    branch: Option<String>,
    apart: bool,
}

fn worktree<'a>(model: &'a Model, root: &Root) -> Option<&'a Worktree> {
    let here = |w: &&Worktree| w.path == root.path();
    let live = |w: &&Worktree| w.status != WorktreeStatus::Retired;
    let mut all = model.worktrees.iter().rev().filter(here);
    all.clone().find(live).or_else(|| all.next())
}

fn repo_of<'a>(model: &'a Model, root: &'a Root) -> &'a Path {
    worktree(model, root).filter(|w| !w.in_place).map_or(root.path(), |w| &w.repo)
}

pub fn session_in<'a>(model: &'a Model, root: &Root) -> Option<&'a Session> {
    let apart = worktree(model, root).filter(|w| !w.in_place)?;
    let mut sessions = model.sessions.iter().rev().filter(|s| s.worktree == apart.id);
    sessions.clone().find(|s| !s.archived).or_else(|| sessions.next())
}

pub fn agent_in(model: &Model, root: &Root) -> bool {
    let busy = |w: &Worktree| w.path == root.path() && w.status == WorktreeStatus::Busy;
    model.worktrees.iter().any(busy)
}

fn place(model: &Model, root: &Root) -> Place {
    let worktree = worktree(model, root);
    let apart = worktree.filter(|w| !w.in_place);
    let repo = repo_of(model, root);
    let project = model.project_of(repo).and_then(|id| model.project(id));
    let folder = || repo.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let session = session_in(model, root);
    let what = match (apart, session) {
        (None, _) => t!(explorer.checkout).to_owned(),
        (_, Some(session)) => t!(explorer.worktree_of, title = session.title),
        (_, None) => t!(explorer.worktree).to_owned(),
    };
    Place {
        name: project.map_or_else(folder, |project| project.name.clone()),
        session: session.map(|session| session.title.clone()),
        what,
        branch: worktree.map(|w| w.branch.clone()),
        apart: apart.is_some(),
    }
}

pub fn width(room: f32) -> f32 {
    WIDTH.min(room * SHARE)
}

fn tight(room: f32) -> f32 {
    ((width(room) - BESIDE) / (WIDTH - BESIDE)).clamp(0., 1.)
}

impl Explorer {
    pub fn width(&self, window: &Window) -> f32 {
        width(self.desk.room(window))
    }

    pub fn new(
        desk: Desk,
        files: Entity<FileView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&desk.model, |this, _, changes, cx| {
            if changes.intersects(Changes::VIEW | Changes::SESSIONS | Changes::PROJECTS) {
                this.look(cx);
            }
        })
        .detach();
        cx.subscribe(&files, |_, _, _: &Touched, cx| cx.notify()).detach();
        cx.subscribe(&files, |this, _, _: &Saved, cx| {
            this.refresh(cx);
            this.reviews.update(cx, |reviews, cx| reviews.look_open(cx));
        })
        .detach();
        cx.subscribe_in(&files, window, |this, _, Shown(shown), window, cx| match shown {
            Some((root, path)) => {
                this.stop_comparing(cx);
                this.reveal(root, path, false, window, cx);
            }
            None if this.desk.shown(cx) => window.focus(&this.rest(cx), cx),
            None => {}
        })
        .detach();
        let query = cx.new(|cx| TextInput::new(|| t!(explorer.search), 1, cx).bare());
        cx.subscribe_in(&query, window, |this, _, _: &Changed, window, cx| {
            this.search.picked = 0;
            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
            this.find(window, cx);
        })
        .detach();
        let reviews = reviews(&desk.model, cx);
        cx.subscribe(&reviews, |this, _, Reviewed(about), cx| {
            let here = match about {
                About::Folder(root) => this.session.is_none() && this.root.as_ref() == Some(root),
                About::Session(id) => this.session == Some(*id),
                About::Gate(_) => false,
            };
            if here {
                this.take_review(cx);
            }
        })
        .detach();
        let downloads = downloads(cx);
        cx.observe(&downloads, |this, downloads, cx| this.supplied(&downloads, cx)).detach();
        let contents = cx.new(|cx| Contents::new(desk.clone(), cx));
        cx.subscribe(&contents, |this, _, _: &Replaced, cx| this.refresh(cx)).detach();
        Self {
            shown: desk.is_own(),
            desk,
            files,
            focus: cx.focus_handle().tab_stop(true),
            query,
            contents,
            in_text: false,
            root: None,
            tree: Tree::default(),
            branch: None,
            no_git: None,
            aim: None,
            missed: None,
            search: Search::default(),
            scroll: keep(UniformListScrollHandle::new(), Part::Interface, cx),
            awake: false,
            seen: None,
            reading: None,
            again: false,
            listing: None,
            waiting: None,
            spot: Rc::default(),
            manage: Manage::default(),
            review: None,
            reviews,
            session: None,
            toured: 0,
            renew: false,
            in_code: true,
            in_tree: true,
            downloaded: downloads.read(cx).finished,
            downloads,
        }
    }

    pub fn wake(&mut self, awake: bool, cx: &mut Context<Self>) {
        if self.awake != awake {
            (self.awake, self.waiting) = (awake, None);
            if awake {
                self.refresh(cx);
            }
        }
    }

    pub fn here(&self, cx: &App) -> Option<Root> {
        let root = self.root.clone().filter(|_| self.desk.shown(cx));
        root.or_else(|| self.desk.at_hand(cx))
    }

    pub fn title(&self, cx: &App) -> Option<String> {
        let place = place(self.desk.model.read(cx), self.root.as_ref()?);
        let branch = self.branch.clone().or(place.branch);
        let (first, last) = match place.session {
            Some(session) => (session, Some(place.name)),
            None => (place.name, None),
        };
        let parts: Vec<_> = [Some(first), branch, last].into_iter().flatten().collect();
        Some(clean(&parts.join(" · "), NAME_CHARS))
    }

    fn leave_session(&mut self, cx: &mut Context<Self>) {
        if self.session.take().is_some() {
            self.reviewed(None, cx);
            self.check(cx);
        }
    }

    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_session(cx);
        if self.desk.shown(cx) {
            let to_tree = self.files.read(cx).is_empty() || !self.has_focus(window, cx);
            return match to_tree {
                true => window.focus(&self.rest(cx), cx),
                false => self.files.update(cx, |files, cx| files.focus(window, cx)),
            };
        }
        if let Some(root) = self.here(cx) {
            self.arrive(&root, window, cx);
        }
    }

    pub fn arrive(&mut self, root: &Root, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.desk.shown(cx) {
            return false;
        }
        self.leave_session(cx);
        self.go(root, cx);
        self.show(window, cx);
        true
    }

    pub fn find_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.desk.shown(cx) {
            self.enter(window, cx);
        }
        if self.desk.shown(cx) && self.root.is_some() {
            self.in_text = false;
            window.focus(&self.query.focus_handle(cx), cx);
            self.query.update(cx, |query, cx| query.select_all(&SelectAll, window, cx));
            cx.notify();
        }
    }

    pub fn find_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.desk.shown(cx) {
            self.enter(window, cx);
        }
        if self.desk.shown(cx) && self.root.is_some() {
            self.in_text = true;
            self.contents.update(cx, |contents, cx| contents.enter(window, cx));
            cx.notify();
        }
    }

    pub fn replace_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_text(window, cx);
        if self.desk.shown(cx) && self.root.is_some() {
            self.contents.update(cx, |contents, cx| contents.show_replace(window, cx));
        }
    }

    #[cfg(test)]
    pub fn contents(&self) -> Entity<Contents> {
        self.contents.clone()
    }

    #[cfg(test)]
    pub fn offered(&self, cx: &App) -> Option<Vec<String>> {
        Some(self.manage.attaching.as_ref()?.0.read(cx).offered(cx))
    }

    #[cfg(test)]
    pub fn in_tree_focus(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    #[cfg(test)]
    pub fn seeking(&self, window: &Window, cx: &App) -> (bool, bool) {
        let names = self.query.focus_handle(cx).is_focused(window);
        (names, self.in_text && self.contents.read(cx).has_focus(window, cx))
    }

    fn show_names(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.in_text = false;
        self.contents.update(cx, |contents, _| contents.pause());
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn rest(&self, cx: &App) -> FocusHandle {
        if self.in_text { self.contents.focus_handle(cx) } else { self.focus.clone() }
    }

    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        match self.in_text {
            true => self.contents.read(cx).has_focus(window, cx),
            false => self.focus.contains_focused(window, cx),
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.renew = true;
        self.refresh(cx);
        if self.in_text {
            self.contents.update(cx, |contents, cx| contents.start(cx));
        }
    }

    pub fn open_folder(&mut self, ask: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_session(cx);
        self.in_text = false;
        self.reveal(&ask.root, &ask.path, true, window, cx);
        self.show(window, cx);
    }

    pub fn show_file(&mut self, ask: &ShowInTree, window: &mut Window, cx: &mut Context<Self>) {
        self.in_text = false;
        self.reveal(&ask.root, &ask.path, false, window, cx);
        self.show(window, cx);
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.desk.show(cx);
        window.focus(&self.rest(cx), cx);
    }

    pub fn go(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.root.as_ref() != Some(root) {
            if let Some(old) = self.root.replace(root.clone()) {
                self.reviews.update(cx, |reviews, _| reviews.leave_folder(&old));
            }
            (self.tree, self.aim, self.missed) = (Tree::default(), None, None);
            (self.manage.naming, self.manage.failed) = (None, None);
            self.unask(cx);
            self.stop_comparing(cx);
            (self.branch, self.no_git) = (None, None);
            (self.reading, self.listing, self.again) = (None, None, false);
            self.session = None;
            self.reviewed(None, cx);
            self.query.update(cx, |query, cx| query.set_text("", cx));
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.files.update(cx, |files, cx| files.stay_in(root, cx));
            self.contents.update(cx, |contents, cx| contents.go(root, cx));
            self.look_again(cx);
            self.refresh(cx);
        }
    }

    fn reveal(
        &mut self,
        root: &Root,
        path: &Path,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go(root, cx);
        self.clear(window, cx);
        self.missed = None;
        match root.inside(path) {
            Some(inside) => {
                let open = if folder { Some(inside.as_path()) } else { inside.parent() };
                self.tree.open(open.unwrap_or(Path::new("")));
                self.aim = Some(inside);
                self.settle();
                self.fetch(cx);
            }
            None if folder => {
                let path = root.join(path);
                self.missed = Some((path.clone(), Trouble::Outside { path }));
            }
            None => {}
        }
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let (model, shown) = (self.desk.model.read(cx), self.desk.shown(cx));
        let here = self.root.as_ref().and_then(|root| worktree(model, root));
        let seen = here.map(|w| (w.status, w.base.clone(), w.tip.clone()));
        let news = shown && (!self.shown || self.seen != seen);
        (self.shown, self.seen) = (shown, seen);
        if news {
            self.refresh(cx);
            self.look_again(cx);
        }
        if !shown {
            self.session = None;
            (self.reading, self.listing, self.waiting) = (None, None, None);
            self.contents.update(cx, |contents, _| contents.pause());
            self.unask(cx);
            if !self.query.read(cx).text().is_empty() {
                self.query.update(cx, |query, cx| query.set_text("", cx));
            }
        }
        cx.notify();
    }

    fn look_again(&mut self, cx: &mut Context<Self>) {
        if self.shown && self.in_text {
            self.contents.update(cx, |contents, cx| contents.resume(cx));
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone().filter(|_| self.shown) else { return };
        self.again = self.reading.is_some();
        if self.again {
            return;
        }
        self.waiting = None;
        let started = Instant::now();
        let list = self.list(self.tree.open_folders(), cx);
        let here = worktree(self.desk.model.read(cx), &root).filter(|w| !w.in_place);
        let base = here.map(|w| w.base.clone());
        let state = cx.background_spawn(async move { State::read(root.path(), base.as_deref()) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let listed = list.await;
            let _ = this.update(cx, |this, cx| this.listed(listed, cx));
            let state = state.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = None;
                this.mark(state, cx);
                if this.again {
                    this.refresh(cx);
                } else {
                    this.check(cx);
                    this.wait(started.elapsed(), cx);
                }
            });
        }));
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let settings = Settings::load();
        let shown = (!settings.findings_off_code, !settings.findings_off_tree);
        if (self.in_code, self.in_tree) != shown {
            (self.in_code, self.in_tree) = shown;
            cx.notify();
        }
        let known = settings.findings && self.no_git.is_none();
        let Some(root) = self.root.clone().filter(|_| known) else {
            return self.reviewed(None, cx);
        };
        let here = worktree(self.desk.model.read(cx), &root);
        if here.is_some_and(|w| w.status == WorktreeStatus::Busy) {
            return;
        }
        let again = std::mem::take(&mut self.renew);
        if let Some(id) = self.session {
            return self.reviews.update(cx, |reviews, cx| match again {
                true => reviews.ask(id, cx),
                false => reviews.look(id, cx),
            });
        }
        let base = here.filter(|w| !w.in_place).map_or("HEAD".to_owned(), |w| w.base.clone());
        let on = self.reviews.update(cx, |reviews, cx| reviews.is_on(cx));
        if on {
            self.reviews.update(cx, |reviews, cx| reviews.ask_folder(&root, &base, again, cx));
        } else {
            self.reviewed(Some(Err(review::Trouble::Missing)), cx);
        }
    }

    fn take_review(&mut self, cx: &mut Context<Self>) {
        let reviews = self.reviews.read(cx);
        let review = match (self.session, &self.root) {
            (Some(id), _) => reviews.of(id).map(|seen| seen.review.clone()),
            (None, Some(root)) => reviews.in_folder(root),
            (None, None) => None,
        };
        self.reviewed(review, cx);
        cx.notify();
    }

    pub fn show_findings(
        &mut self,
        root: &Root,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.in_text = false;
        self.go(root, cx);
        self.show(window, cx);
        self.session = Some(session);
        self.take_review(cx);
        self.toured = 0;
        if let Some(open) = self.next_finding() {
            self.files.update(cx, |files, cx| files.open(&open, None, window, cx));
        }
    }

    fn reviewed(
        &mut self,
        review: Option<Result<Arc<Review>, review::Trouble>>,
        cx: &mut Context<Self>,
    ) {
        if self.review != review {
            (self.review, self.toured) = (review, 0);
            cx.notify();
        }
        let good = self.review.as_ref().and_then(|review| review.as_ref().ok()).cloned();
        let good = self.root.clone().zip(good).filter(|_| self.in_code);
        self.files.update(cx, |files, cx| files.reviewed(good, cx));
    }

    fn supplied(&mut self, downloads: &Entity<Downloads>, cx: &mut Context<Self>) {
        let finished = downloads.read(cx).finished;
        if std::mem::replace(&mut self.downloaded, finished) != finished {
            self.renew = true;
            self.check(cx);
        }
        cx.notify();
    }

    fn hint(&self, cx: &mut Context<Self>) -> Option<Div> {
        let review = self.review.as_ref()?.as_ref().ok()?;
        let pending = review.pending.as_ref()?;
        let downloads = self.downloads.read(cx);
        if !downloads.hint || downloads.brought(&pending.kinds) {
            return None;
        }
        let folder = self.root.as_ref()?.path().to_owned();
        let kinds = pending.kinds.join(", ");
        let link = |id: &'static str, label: &'static str, color| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .text_color(color)
                .hover(|s| s.underline())
                .aria_label(label)
                .child(label)
        };
        let line = div().flex_none().px_4().pb_2().pl(px(40.)).text_size(SMALL);
        let line = line.flex().flex_col().gap_1();
        let links = div().flex().flex_wrap().gap_x_3();
        let hide = || {
            link("hide-hint", t!(supplies.hide), COLOR_TEXT_MUTED)
                .on_click(cx.listener(|this, _, _, cx| this.hide_hint(cx)))
        };
        let install = |label| {
            let kinds = pending.kinds.clone();
            link("install", label, COLOR_ACCENT_CERENKOV).on_click(cx.listener(
                move |this, _, _, cx| {
                    let (folder, kinds) = (folder.clone(), kinds.clone());
                    this.downloads.update(cx, |downloads, cx| downloads.start(folder, kinds, cx));
                },
            ))
        };
        Some(match &downloads.step {
            Step::Working { .. } => {
                let stop = link("stop-download", t!(common.cancel), COLOR_TEXT_MUTED).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.downloads.update(cx, |downloads, cx| downloads.stop(cx));
                    }),
                );
                let told = muted().flex_1().min_w_0().children(downloads.told());
                let head = div().flex().gap_3().child(told);
                line.child(head.when(!downloads.is_stopping(), |head| head.child(stop)))
                    .children(downloads.bar())
            }
            Step::Failed(reason) => line
                .child(div().text_color(COLOR_SEMANTIC_FAULT).child(reason.clone()))
                .child(links.child(install(t!(supplies.retry))).child(hide())),
            Step::Idle => match pending.size {
                Some(size) => {
                    let text = t!(supplies.hint, kinds = kinds, size = megabytes(size));
                    let links = links.child(install(t!(supplies.install))).child(hide());
                    line.child(muted().child(text)).child(links)
                }
                None => {
                    let text = t!(supplies.hint_unusable, kinds = kinds);
                    line.child(muted().child(text)).child(links.child(hide()))
                }
            },
        })
    }

    fn hide_hint(&mut self, cx: &mut Context<Self>) {
        let model = self.desk.model.clone();
        self.downloads.update(cx, |downloads, cx| downloads.show_hint(false, &model, cx));
    }

    fn next_finding(&mut self) -> Option<OpenFile> {
        let (Some(root), Some(Ok(review))) = (&self.root, &self.review) else { return None };
        let count = review.findings.len().max(1);
        let finding = review.findings.get(self.toured % count)?;
        let (path, lines) = (finding.path.clone(), finding.line.map(|line| line..=line));
        self.toured = (self.toured + 1) % count;
        Some(OpenFile { root: root.clone(), path, lines })
    }

    fn tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.next_finding() {
            window.dispatch_action(Box::new(open), cx);
        }
    }

    fn alarm(&self, ix: usize, path: &Path) -> Option<Stateful<Div>> {
        let review = self.review.as_ref().filter(|_| self.in_tree)?.as_ref().ok()?;
        let level = review.level_in(path)?;
        let (count, color) = (review.count_in(path), color_of(level));
        let about = SharedString::from(summary_of(review.under(path)));
        let sign = div()
            .id(("alarm", ix))
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .text_size(SMALL)
            .text_color(color)
            .aria_label(about.clone())
            .tooltip(move |_, cx| tip_view(about.clone(), cx));
        Some(sign.child(glyph(sign_of(level), 14., color)).child(count.to_string()))
    }

    fn verdict(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let seen = self.session.and_then(|id| self.reviews.read(cx).of(id));
        let (title, note, level) = match self.review.as_ref()? {
            Ok(review) if let Some(seen) = &seen => {
                let notes = seen.since().into_iter().chain(seen.covers());
                let notes = notes.chain(review.note.clone());
                let notes = notes.collect::<Vec<_>>().join(" ");
                (told(seen), Some(notes).filter(|notes| !notes.is_empty()), review.level())
            }
            Ok(review) => {
                let left_out = Some(review.left_out).filter(|n| *n > 0);
                let left_out = left_out.map(|n| t!(findings.left_out, n = n));
                (review.title.clone(), review.note.clone().or(left_out), review.level())
            }
            Err(trouble) => (trouble.to_string(), None, None),
        };
        let good = self.review.as_ref().and_then(|review| review.as_ref().ok());
        let whole = note.as_ref().filter(|_| seen.is_some()).into_iter();
        let remarks = good.into_iter().flat_map(|review| &review.remarks);
        let remarks = whole.chain(remarks).map(String::as_str).collect::<Vec<_>>().join("\n");
        let remarks = Some(remarks).filter(|told| !told.is_empty());
        let doubtful = note.is_some() || good.is_none_or(|review| review.pending.is_some());
        let old = seen.as_ref().is_some_and(|seen| seen.old);
        let color = match level {
            Some(level) if !old => color_of(level),
            _ if old || doubtful => COLOR_TEXT_MUTED,
            _ => COLOR_SEMANTIC_VERIFIED,
        };
        let icon = glyph("dome", 16., color);
        let about = div()
            .flex_1()
            .min_w_0()
            .child(title)
            .children(note.map(|note| muted().line_clamp(4).text_ellipsis().child(note)));
        let line = div()
            .id("verdict")
            .flex_none()
            .px_4()
            .py_2()
            .flex()
            .items_start()
            .gap_2()
            .border_t_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .text_size(SMALL)
            .child(div().flex_none().pt(px(2.)).child(icon))
            .child(about);
        let line = line.when_some(remarks, |line, remarks| {
            let remarks = SharedString::from(remarks);
            line.tooltip(move |_, cx| tip_view(remarks.clone(), cx))
        });
        Some(line.when(level.is_some(), |line| {
            line.aria_label(t!(findings.next))
                .cursor_pointer()
                .hover(|s| s.bg(veil(0.05)))
                .on_click(cx.listener(|this, _, window, cx| this.tour(window, cx)))
        }))
    }

    fn wait(&mut self, took: Duration, cx: &mut Context<Self>) {
        let model = self.desk.model.read(cx);
        let here = self.root.as_ref().and_then(|root| worktree(model, root));
        if !self.shown || !self.awake || here.is_none_or(|w| w.status != WorktreeStatus::Busy) {
            return;
        }
        let rest = LOOK_EVERY.max(took * REST);
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(rest).await;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        }));
    }

    fn list(&self, folders: Vec<PathBuf>, cx: &App) -> Task<Listed> {
        let root = self.root.clone();
        cx.background_spawn(async move {
            let list = |folder: PathBuf| {
                let listing = root.as_ref()?.list_now(&folder, Reach::Project);
                Some((folder, listing))
            };
            folders.into_iter().filter_map(list).collect()
        })
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let unread = self.tree.unread();
        if unread.is_empty() || !self.shown {
            return;
        }
        let list = self.list(unread, cx);
        self.listing = Some(cx.spawn(async move |this, cx| {
            let listed = list.await;
            let _ = this.update(cx, |this, cx| this.listed(listed, cx));
        }));
    }

    fn listed(&mut self, listed: Listed, cx: &mut Context<Self>) {
        let changed = self.tree.list(listed);
        self.settle();
        self.tree.forget_missing();
        self.follow_name();
        if changed {
            cx.notify();
        }
    }

    fn settle(&mut self) {
        let Some(aim) = self.aim.take_if(|_| self.tree.unread().is_empty()) else { return };
        if let Some(ix) = self.tree.select(&aim) {
            let strategy = match self.tree.rows[ix].is_folder() {
                true => ScrollStrategy::Top,
                false => ScrollStrategy::Center,
            };
            self.scroll.scroll_to_item(ix, strategy);
        } else if let Some(trouble) = self.tree.trouble(&aim).cloned() {
            self.missed = Some((aim, trouble));
        }
    }

    fn mark(&mut self, state: Result<State, String>, cx: &mut Context<Self>) {
        let (state, no_git) = match state {
            Ok(state) => (state, None),
            Err(reason) => (State::default(), Some(reason)),
        };
        let news = (&self.branch, &self.no_git) != (&state.branch, &no_git);
        (self.branch, self.no_git) = (state.branch.clone(), no_git);
        if self.tree.mark(state) || news {
            cx.notify();
        }
    }

    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().trim().to_owned();
        let Some(root) = self.root.clone().filter(|_| !query.is_empty()) else {
            self.search = Search::default();
            return cx.notify();
        };
        self.search.again = self.search.running.is_some();
        if self.search.again {
            return;
        }
        let (names, within) = (self.search.names.clone(), self.manage.within.clone());
        let found = cx.background_spawn(async move {
            let names = names.unwrap_or_else(|| Arc::new(root.names()));
            let inside = |path: &&PathBuf| within.as_ref().is_none_or(|w| path.starts_with(w));
            let hits = search(names.paths.iter().filter(inside), &query);
            (names, hits)
        });
        self.search.running = Some(cx.spawn_in(window, async move |this, cx| {
            let (names, hits) = found.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.search.running = None;
                (this.search.names, this.search.hits) = (Some(names), hits);
                if this.search.again {
                    this.find(window, cx);
                } else if this.search.open {
                    this.confirm(window, cx);
                }
                cx.notify();
            });
        }));
    }

    fn searching(&self, cx: &App) -> bool {
        !self.query.read(cx).text().trim().is_empty()
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query.read(cx).text().is_empty() {
            self.query.update(cx, |query, cx| query.set_text("", cx));
            self.search = Search::default();
        }
        self.manage.within = None;
        if self.query.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.manage.naming.is_some() {
            return;
        }
        (self.missed, self.manage.failed) = (None, None);
        let to = if self.searching(cx) {
            let last = self.search.hits.len().saturating_sub(1);
            self.search.picked = self.search.picked.saturating_add_signed(by).min(last);
            Some(self.search.picked)
        } else {
            self.tree.step(by)
        };
        self.follow(to, cx);
    }

    fn follow(&mut self, to: Option<usize>, cx: &mut Context<Self>) {
        if let Some(ix) = to {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.manage.naming.is_some() {
            self.commit_name(window, cx);
        } else if self.searching(cx) {
            self.search.open = self.search.running.is_some();
            if !self.search.open
                && let Some(path) = self.search.hits.get(self.search.picked)
            {
                self.open(path.clone(), window, cx);
            }
        } else if let Some(ix) = self.tree.selected() {
            self.press(ix, window, cx);
        }
    }

    fn press(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tree.rows.get(ix).cloned() else { return };
        let What::Entry { open, .. } = row.what else { return };
        (self.missed, self.manage.failed) = (None, None);
        self.tree.select(&row.path);
        match row.is_folder() {
            true if open => self.tree.close(&row.path),
            true => self.tree.open(&row.path),
            false => self.open(row.path, window, cx),
        }
        self.fetch(cx);
        cx.notify();
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            window.dispatch_action(Box::new(OpenFile { root, path, lines: None }), cx);
        }
    }

    fn header(&self, short: bool, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let place = place(self.desk.model.read(cx), self.root.as_ref()?);
        let color = if place.apart { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let back = icon_button("back", "back", t!(viewer.back), Look::Ghost, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(Dismiss), cx));
        let apart = icon_button("apart", "window", t!(viewer.other_window), Look::Ghost, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenWindow), cx));
        let own = self.desk.is_own();
        let all = SharedString::from(format!("{} /", t!(nav.projects)));
        let taken = text_width(&all, window) + text_width(&place.name, window);
        let chosen = !own && self.desk.model.read(cx).has_chosen();
        let fits = HEADER + taken * SMALLER <= self.width(window);
        let all = (chosen && fits).then_some(all);
        let refresh = icon_button("refresh", "refresh", t!(explorer.refresh), Look::Ghost, true)
            .on_click(cx.listener(|this, _, _, cx| this.reload(cx)));
        let line = |icon, text: String| {
            let text = div().min_w_0().truncate().child(clean(&text, NAME_CHARS));
            div().flex().items_center().gap_1p5().child(glyph(icon, 13., color)).child(text)
        };
        let branch = self.branch.clone().or(place.branch);
        let title = div()
            .h(px(46.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .when(!own, |d| d.child(back))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .children(all.map(|all| muted().flex_none().mr_1().child(all)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(place.name),
                    ),
            )
            .child(div().flex_none().flex().child(refresh).when(!own, |d| d.child(apart)));
        let about = muted()
            .px_4()
            .pb_2()
            .text_size(SMALL)
            .child(line("folder", place.what))
            .children(branch.map(|branch| line("branch", branch)));
        Some(div().flex_none().child(title).when(!short, |d| d.child(about)))
    }

    fn kinds(&self, cx: &mut Context<Self>) -> Div {
        let kind = |id, label: &'static str, on, keys: SharedString| {
            let about = SharedString::from(format!("{label} ({keys})"));
            tab(id, label, on)
                .h(px(26.))
                .flex_1()
                .text_size(SMALL)
                .aria_selected(on)
                .tooltip(move |_, cx| tip_view(about.clone(), cx))
        };
        let names = kind("names", t!(explorer.names), !self.in_text, shortcut(&FindFile, cx))
            .on_click(cx.listener(|this, _, window, cx| this.show_names(window, cx)));
        let text = kind("text", t!(explorer.text), self.in_text, shortcut(&FindText, cx))
            .on_click(cx.listener(|this, _, window, cx| this.find_text(window, cx)));
        div().flex_none().mx_3().mb_2().flex().gap_1().child(names).child(text)
    }

    fn finder(&self, window: &Window, cx: &App) -> Div {
        div()
            .flex_none()
            .mx_3()
            .mb_2()
            .h(px(34.))
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(COLOR_SURFACE_VOID)
            .child(glyph("search", 14., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().child(self.query.clone()))
            .when(self.width(window) >= WIDTH, |d| d.child(keys(shortcut(&FindFile, cx))))
    }

    fn row(&self, ix: usize, focused: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let row = &self.tree.rows[ix];
        let line =
            line(ix, self.tree.is_selected(row), focused).pl(px(8. + INDENT * row.depth as f32));
        let path = row.path.clone();
        let line = line.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus, cx);
                this.tree.select(&path);
                this.show_menu(&path, ev.position, window, cx);
            }),
        );
        let line = line.when(self.tree.is_selected(row), |line| line.child(self.marker()));
        if let What::New(kind) = &row.what {
            let icon = if *kind == Kind::Folder { "folder" } else { "file" };
            let line = line.child(div().size(px(12.)).flex_none());
            return line.child(glyph(icon, 16., COLOR_TEXT_MUTED)).children(self.new_field());
        }
        let What::Entry { kind, ignored, open, change, touched } = &row.what else {
            let (text, color) = match &row.what {
                What::Reading => (t!(explorer.reading).to_owned(), COLOR_SYNTAX_COMMENT),
                What::Empty => (t!(explorer.empty).to_owned(), COLOR_SYNTAX_COMMENT),
                What::Cut => (t!(explorer.cut).to_owned(), COLOR_SEMANTIC_CHECKPOINT),
                What::Trouble(trouble) => (trouble.to_string(), COLOR_SEMANTIC_FAULT),
                What::Entry { .. } | What::New(_) => unreachable!(),
            };
            let text = div().min_w_0().truncate().child(text);
            return line.pl(px(26. + INDENT * row.depth as f32)).text_color(color).child(text);
        };
        let quiet = *ignored || matches!(kind, Kind::Special | Kind::Broken);
        let color = match change.map(change_look) {
            Some((_, _, color)) => color,
            None if quiet => COLOR_SYNTAX_COMMENT,
            None => COLOR_TEXT_PRIMARY,
        };
        let chevron = match kind {
            Kind::Folder if *open => Some("chevron"),
            Kind::Folder => Some("chevron-right"),
            _ => None,
        };
        let icon = match kind {
            Kind::Folder => glyph("folder", 16., COLOR_TEXT_MUTED).into_any_element(),
            _ => file_glyph(&row.path, 16.),
        };
        let gone = *change == Some(Change::Deleted);
        let line = line
            .child(
                div()
                    .size(px(12.))
                    .flex_none()
                    .children(chevron.map(|name| glyph(name, 12., COLOR_TEXT_MUTED))),
            )
            .child(div().flex_none().when(quiet || gone, |d| d.opacity(0.5)).child(icon));
        if let Some(field) = self.field(&row.path) {
            return line.child(field);
        }
        let line = match kind {
            Kind::File | Kind::Folder if !gone => self.carried(line, &row.path),
            _ => line,
        };
        self.lands(line, &row.path, cx)
            .cursor_pointer()
            .when(self.is_cut(&row.path), |d| d.opacity(0.5))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.press(ix, window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .when(gone, |d| d.line_through())
                    .child(name(&row.path)),
            )
            .when(matches!(kind, Kind::File | Kind::Folder) && !gone, |d| {
                d.child(self.add(ix, &row.path, cx))
            })
            .children(self.unsaved(&row.path, cx))
            .children(self.alarm(ix, &row.path))
            .children(change.map(mark))
            .when(change.is_none() && *touched, |d| {
                d.child(dot(COLOR_SEMANTIC_CHECKPOINT).size(px(6.)).mr_1())
            })
    }

    fn marker(&self) -> impl IntoElement + use<> {
        let spot = self.spot.clone();
        let mark = canvas(move |bounds, _, _| spot.set(bounds.center()), |_, _, _, _| {});
        mark.absolute().inset_0()
    }

    fn unsaved(&self, path: &Path, cx: &App) -> Option<Div> {
        let path = self.root.as_ref()?.join(path);
        let unsaved = self.files.read(cx).is_unsaved(&path);
        unsaved.then(|| muted().flex_none().text_size(SMALL).child(t!(viewer.unsaved)))
    }

    fn add(&self, ix: usize, path: &Path, cx: &mut Context<Self>) -> Div {
        let spot = Rc::new(Cell::new(Point::default()));
        let (seen, open) = (spot.clone(), self.is_attaching(path));
        let mark = canvas(move |bounds, _, _| seen.set(bounds.bottom_left()), |_, _, _, _| {});
        let path = path.to_owned();
        let add = icon_button(("attach", ix), "plus", t!(attach.to_session), Look::Ghost, true)
            .size(px(20.))
            .flex_none()
            .when(open, |d| d.bg(veil(0.13)))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus, cx);
                this.tree.select(&path);
                this.attach(&path, spot.get(), window, cx);
            }));
        div()
            .relative()
            .flex_none()
            .when(!open, |d| d.invisible().group_hover("file", |s| s.visible()))
            .child(mark.absolute().inset_0())
            .child(add)
    }

    fn hit(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let path = &self.search.hits[ix];
        let folder = path.parent().unwrap_or(Path::new("")).to_string_lossy();
        let change = self.tree.change(path);
        let color = change.map_or(COLOR_TEXT_PRIMARY, |change| change_look(change).2);
        let picked = ix == self.search.picked;
        let target = path.clone();
        self.carried(line(ix, picked, true), path)
            .pl_2()
            .when(picked, |line| line.child(self.marker()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.search.picked = ix;
                    this.show_menu(&target, ev.position, window, cx);
                }),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.search.picked = ix;
                this.confirm(window, cx);
            }))
            .child(file_glyph(path, 16.))
            .child(div().flex_none().max_w(px(190.)).truncate().text_color(color).child(name(path)))
            .child(
                muted()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(SMALL)
                    .child(clean(&folder, NAME_CHARS)),
            )
            .children(change.map(mark))
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let searching = self.searching(cx);
        let whole = div().flex_1().min_h_0().px_2().pb_2();
        if searching && self.search.hits.is_empty() {
            let text = match self.search.running {
                Some(_) => t!(explorer.searching),
                None => t!(explorer.none),
            };
            return whole.child(placeholder(text));
        }
        let focused = self.focus.is_focused(window);
        let len = if searching { self.search.hits.len() } else { self.tree.rows.len() };
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            let row = |ix| if searching { this.hit(ix, cx) } else { this.row(ix, focused, cx) };
            range.map(row).collect()
        });
        let whole = if searching { whole } else { self.lands(whole, Path::new(""), cx) };
        whole.child(uniform_list("rows", len, rows).track_scroll(&self.scroll).size_full())
    }
}

type Listed = Vec<(PathBuf, Result<crate::files::Listing, Trouble>)>;

fn name(path: &Path) -> String {
    clean(&path.file_name().unwrap_or_default().to_string_lossy(), NAME_CHARS)
}

fn line(ix: usize, selected: bool, focused: bool) -> Stateful<Div> {
    div()
        .id(ix)
        .relative()
        .group("file")
        .h(px(ROW_H))
        .w_full()
        .pr_2()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(RADIUS_BADGE))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected, |d| d.bg(veil(0.11)))
        .when(selected && focused, |d| d.border_color(fade(COLOR_ACCENT_CERENKOV, 0.6)))
        .when(!selected, |d| d.hover(|s| s.bg(veil(0.05))))
}

fn change_look(change: Change) -> (&'static str, &'static str, gpui::Rgba) {
    match change {
        Change::New => ("A", t!(explorer.new), COLOR_SEMANTIC_VERIFIED),
        Change::Edited => ("M", t!(explorer.edited), COLOR_SEMANTIC_CHECKPOINT),
        Change::Deleted => ("D", t!(explorer.deleted), COLOR_SEMANTIC_FAULT),
    }
}

fn mark(change: Change) -> Stateful<Div> {
    let (letter, label, color) = change_look(change);
    div()
        .id("change")
        .flex_none()
        .aria_label(label)
        .text_size(SMALL)
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(letter)
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.seat_name(window, cx);
        let short = units(window.viewport_size().height) < SHORT;
        let whole =
            div().size_full().flex().flex_col().border_r_1().border_color(COLOR_BORDER_SUBTLE);
        if self.in_text {
            return whole
                .key_context("Contents")
                .on_action(cx.listener(|this, _: &Refresh, _, cx| this.reload(cx)))
                .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.show_names(window, cx)))
                .children(self.header(short, window, cx))
                .child(self.kinds(cx))
                .child(self.contents.clone())
                .children(self.verdict(cx))
                .children(self.hint(cx));
        }
        let missed = self.missed.as_ref().map(|(path, why)| {
            let path = clean(&path.to_string_lossy(), NAME_CHARS);
            warning(t!(explorer.missed, path = path, why = why)).mx_3().mb_2().text_size(SMALL)
        });
        let small = |text: String, color| {
            div().flex_none().px_4().pb_2().text_size(SMALL).text_color(color).child(text)
        };
        let no_git = self.no_git.as_ref().map(|reason| {
            small(t!(explorer.no_git, reason = clean(reason, NAME_CHARS)), COLOR_SYNTAX_COMMENT)
        });
        let cut = self.search.names.as_ref().is_some_and(|names| names.cut).then(|| {
            let n = self.search.names.as_ref().map_or(0, |names| names.paths.len());
            small(t!(explorer.search_cut, n = n), COLOR_SEMANTIC_CHECKPOINT)
        });
        whole
            .key_context("Explorer")
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.step(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.step(isize::MAX, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(
                cx.listener(|this, _: &OpenMenu, window, cx| this.show_menu_here(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Rename, window, cx| this.rename_target(window, cx)))
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| this.edit_target_outside(cx)))
            .on_action(cx.listener(|this, _: &Discard, window, cx| this.discard_target(window, cx)))
            .on_action(cx.listener(|this, _: &Cut, window, cx| this.cut_target(window, cx)))
            .on_action(cx.listener(|this, _: &Copy, window, cx| this.copy_target(window, cx)))
            .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste_here(window, cx)))
            .on_action(cx.listener(|this, _: &Enter, _, cx| {
                let to = this.tree.enter();
                this.fetch(cx);
                this.follow(to, cx);
            }))
            .on_action(cx.listener(|this, _: &Leave, _, cx| {
                let to = this.tree.shut();
                this.follow(to, cx);
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.manage.naming.is_some() {
                    this.stop_naming(cx);
                    return window.focus(&this.focus, cx);
                }
                match this.query.focus_handle(cx).is_focused(window) || this.searching(cx) {
                    true => {
                        this.clear(window, cx);
                        cx.notify();
                    }
                    false => cx.propagate(),
                }
            }))
            .children(self.header(short, window, cx))
            .child(self.kinds(cx))
            .child(self.finder(window, cx))
            .children(self.scope(cx))
            .children(self.failure(cx))
            .children(missed)
            .children(no_git)
            .children(cut)
            .child(
                div()
                    .key_context("Tree")
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            this.show_menu(Path::new(""), ev.position, window, cx);
                        }),
                    )
                    .child(self.body(window, cx)),
            )
            .children(self.verdict(cx))
            .children(self.hint(cx))
            .children(self.manage.menu.as_ref().map(|(menu, _)| menu.clone()))
            .children(self.manage.attaching.as_ref().map(|(menu, ..)| menu.clone()))
    }
}
