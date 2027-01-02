use std::{path::Path, time::Duration};

use gpui::{
    Action, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, MouseButton,
    MouseDownEvent, Stateful, StyleRefinement, Subscription, Task, Window, WindowHandle, div,
    prelude::*,
};
use stardust_core::SessionId;
use stardust_texts::t;

use super::{
    ChooseSecurity, CloseWindow, Dismiss, FindFile, FindInTalk, FindText, FixFindings, FocusNext,
    FocusPrevious, NewProject, NewSession, OpenFolderInEditor, OpenInEditor, OpenPalette,
    OpenSignIn, OpenWindow, ReopenFile, ReplaceText, ReviewSession, ShowFiles, ShowGraph, ShowHome,
    ShowSettings, ShowStardome, ShowWork, StartProject, StopProject, ToggleChanges, ToggleEvents,
    TogglePanel, ToggleProject, ToggleTerminal, act,
    answer::Answers,
    desk::{self, Desk, Post},
    dock::Dock,
    editor,
    explorer::{Explorer, OpenFolder, Restaged, ShowInTree, session_in},
    farewell::Farewell,
    file_view::{FileView, OpenFile, findings::AskAgent, folder, is_for_text},
    files_window::FilesWindow,
    home::Home,
    limits::Limits,
    manager::Manager,
    modes::{ChooseMode, ModePicker, SwitchMode, Warner, warner},
    monitor::Monitor,
    palette::{Offer, Palette, Picked},
    project::ProjectView,
    project_list::{Chosen, ProjectList, Wanted},
    reviews::reviews,
    run::{RunView, ShowFindings},
    service,
    session_start::SessionStart,
    settings::SettingsView,
    shortcuts::shortcut,
    sidebar::Sidebar,
    sign_in::{Outcome, SignIn},
    stardome::StardomeView,
    terminals::{self, Terminals},
    titlebar::{self, Side},
    tray::{BringFiles, To},
    watch,
    welcome::Welcome,
    widgets::*,
    work::Work,
};
use crate::{
    client::Status,
    files,
    frame::{self, Frame, Which},
    model::{Changes, DockTab, Model, Notice, View},
    settings::Settings,
    text::live,
    theme::*,
};

pub const FRAME: f32 = 8.;

const BUSY: Duration = Duration::from_millis(50);

pub struct Root {
    model: Entity<Model>,
    focus: FocusHandle,
    top: Entity<TopBar>,
    status: Entity<StatusBar>,
    sidebar: Entity<Sidebar>,
    welcome: Entity<Welcome>,
    home: Entity<Home>,
    work: Entity<Work>,
    dock: Entity<Dock>,
    terminals: Entity<Terminals>,
    run: Entity<RunView>,
    project: Entity<ProjectView>,
    projects: Entity<ProjectList>,
    settings: Entity<SettingsView>,
    stardome: Entity<StardomeView>,
    files: Entity<FileView>,
    explorer: Entity<Explorer>,
    manager: Entity<Manager>,
    start: Entity<SessionStart>,
    palette: Option<(Entity<Palette>, Subscription)>,
    sign_in: Option<(Entity<SignIn>, Subscription)>,
    notice_timer: Task<()>,
    came_from: Option<FocusHandle>,
    farewell: Entity<Farewell>,
    warner: Entity<Warner>,
    opening: Option<Task<()>>,
    _focus_lost: Subscription,
}

impl Root {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::VIEW | Changes::STATUS | Changes::NOTICE, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::NOTICE) {
                desk::tell(cx);
                this.expire_notice(model.read(cx).notice.clone(), cx);
            }
        })
        .detach();
        frame::remember(Which::Main, window, cx, |this, window, cx| !this.may_leave(window, cx));
        cx.observe_window_activation(window, |this, window, cx| {
            desk::focus(window, cx);
            if window.is_window_active() {
                reviews(&this.model, cx).update(cx, |reviews, cx| reviews.look_open(cx));
                this.projects.update(cx, |projects, cx| projects.refresh(cx));
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let focus = this.rest(cx);
            window.focus(&focus, cx);
            window.defer(cx, |window, _| window.refresh());
        });
        let answers = Answers::default();
        let start = cx.new(|cx| SessionStart::new(model.clone(), window, cx));
        let desk = Desk::main(model.clone());
        let files = cx.new(|cx| FileView::new(desk.clone(), cx));
        let explorer = cx.new(|cx| Explorer::new(desk.clone(), files.clone(), window, cx));
        let terminals = cx.new(|cx| Terminals::new(model.clone(), window, cx));
        let farewell = cx.new(|cx| {
            let terminals = Some(terminals.clone());
            Farewell::new(Which::Main, files.clone(), terminals, focus.clone(), window, cx)
        });
        cx.observe(&farewell, |_, _, cx| cx.notify()).detach();
        let post = Post {
            desk,
            window: window.window_handle(),
            files: files.clone(),
            explorer: explorer.clone(),
        };
        desk::take(post, cx);
        cx.subscribe(&explorer, |_, _, _: &Restaged, cx| cx.notify()).detach();
        let manager = cx.new(|cx| Manager::new(model.clone(), terminals.clone(), window, cx));
        cx.observe(&manager, |_, _, cx| cx.notify()).detach();
        let warner = warner(&model, cx);
        cx.observe(&warner, |_, _, cx| cx.notify()).detach();
        let stardome = cx.new(|cx| StardomeView::new(model.clone(), cx));
        let projects = cx.new(|cx| ProjectList::new(model.clone(), cx));
        cx.subscribe_in(&projects, window, |this, _, chosen: &Chosen, window, cx| {
            let Chosen { root, wanted } = chosen;
            if *wanted == Wanted::Window {
                act(&this.model, cx, Model::back);
                window.focus(&this.focus, cx);
            }
            this.serve(root, *wanted, window, cx);
        })
        .detach();
        Self {
            focus,
            top: cx.new(|cx| TopBar::new(model.clone(), cx)),
            status: cx.new(|cx| StatusBar::new(model.clone(), terminals.clone(), cx)),
            sidebar: cx.new(|cx| Sidebar::new(model.clone(), manager.clone(), window, cx)),
            welcome: cx.new(|cx| Welcome::new(window, cx)),
            home: cx.new(|cx| Home::new(model.clone(), window, cx)),
            work: cx.new(|cx| Work::new(model.clone(), answers.clone(), window, cx)),
            dock: cx.new(|cx| Dock::new(model.clone(), terminals.clone(), cx)),
            run: cx.new(|cx| {
                let (files, manager) = (files.clone(), manager.clone());
                RunView::new(model.clone(), answers, files, manager, window, cx)
            }),
            project: cx.new(|cx| ProjectView::new(model.clone(), terminals.clone(), cx)),
            projects,
            settings: cx.new(|cx| SettingsView::new(model.clone(), stardome.clone(), window, cx)),
            stardome,
            files,
            explorer,
            manager,
            terminals,
            start,
            model,
            palette: None,
            sign_in: None,
            notice_timer: Task::ready(()),
            came_from: None,
            farewell,
            warner,
            opening: None,
            _focus_lost: focus_lost,
        }
    }

    fn expire_notice(&mut self, notice: Option<Notice>, cx: &mut Context<Self>) {
        self.notice_timer = match notice {
            Some(Notice { error: false, .. }) => cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(6)).await;
                let _ = this.update(cx, |this, cx| act(&this.model, cx, Model::dismiss_notice));
            }),
            _ => Task::ready(()),
        };
    }

    fn rest(&self, cx: &App) -> FocusHandle {
        match self.model.read(cx).is_choosing() {
            true => self.projects.focus_handle(cx),
            false => self.focus.clone(),
        }
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.focus(&self.rest(cx), cx);
            cx.notify();
        }
    }

    fn open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.explorer.read(cx).here(cx);
        let files = self.files.read(cx);
        let model = self.model.read(cx);
        let shown = model.shows_files() || model.file_beside().is_some();
        let talk = self.run.read(cx).talks(window, cx);
        let (text, closed) = (shown && files.is_editable(), files.has_closed());
        let file = shown && !files.is_empty();
        let folder = self.place(cx).is_some();
        let open = match model.view {
            View::Session(id) => model.session(id).filter(|session| !session.archived),
            _ => None,
        };
        let open = open.map(|session| session.id);
        let all = reviews(&self.model, cx);
        let fixes = open.is_some_and(|id| all.read(cx).to_fix(id).is_some());
        let security = self.run.read(cx).offers_security(cx);
        let modes = self.modes(cx).map_or_else(Vec::new, |modes| modes.read(cx).offers(cx));
        let offer = Offer { text, file, folder, closed, talk, fixes, security, modes };
        let palette = cx.new(|cx| Palette::new(self.model.clone(), root, offer, window, cx));
        let picked = cx.subscribe_in(&palette, window, |this, _, picked: &Picked, window, cx| {
            this.close_palette(window, cx);
            if let Some(action) = &picked.0 {
                if is_for_text(&**action) {
                    this.files.update(cx, |files, cx| files.focus(window, cx));
                }
                window.dispatch_action(action.boxed_clone(), cx);
            }
        });
        self.palette = Some((palette, picked));
        cx.notify();
    }

    fn modes(&self, cx: &App) -> Option<Entity<ModePicker>> {
        let model = self.model.read(cx);
        match model.view {
            _ if model.viewing => None,
            View::NewSession => Some(self.start.read(cx).mode().clone()),
            View::Session(_) | View::Workflow => Some(self.run.read(cx).mode(cx)),
            _ => None,
        }
    }

    fn choose_mode(&mut self, _: &ChooseMode, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let Some(modes) = self.modes(cx) else { return };
        if let View::Session(id) = self.model.read(cx).view {
            act(&self.model, cx, |m| m.talk_to(id));
        }
        window.defer(cx, move |window, cx| {
            modes.update(cx, |modes, cx| modes.show(window, cx));
        });
    }

    fn switch_mode(&mut self, ask: &SwitchMode, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if let Some(modes) = self.modes(cx) {
            modes.update(cx, |modes, cx| modes.switch(ask.0, window, cx));
        }
    }

    fn place(&self, cx: &App) -> Option<files::Root> {
        let model = self.model.read(cx);
        match model.viewing {
            true => self.explorer.read(cx).here(cx),
            false => folder(model),
        }
    }

    fn open_in_editor(&mut self, _: &OpenInEditor, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let model = self.model.read(cx);
        let shown = model.shows_files() || model.file_beside().is_some();
        let file = self.files.read(cx).in_editor().filter(|_| shown);
        editor::open_place(file, self.place(cx), &self.model, cx);
    }

    pub fn choose_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        self.show_settings(window, cx);
        self.settings.update(cx, |settings, cx| settings.show_editors(cx));
    }

    fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.show(View::Settings, cx);
        self.settings.update(cx, |settings, cx| settings.enter(cx));
    }

    fn open_sign_in(&mut self, ask: &OpenSignIn, window: &mut Window, cx: &mut Context<Self>) {
        let sign_in = cx.new(|cx| SignIn::new(self.model.clone(), ask.0, cx));
        let backend = ask.0;
        let outcome =
            cx.subscribe_in(&sign_in, window, move |this, _, outcome, window, cx| match outcome {
                Outcome::Ready => {
                    act(&this.model, cx, |m| m.forget_usage(backend));
                    this.start.update(cx, |start, cx| start.read_models(cx));
                }
                Outcome::Closed => this.close_sign_in(window, cx),
            });
        self.sign_in = Some((sign_in, outcome));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn close_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sign_in = None;
        window.focus(&self.rest(cx), cx);
        cx.notify();
    }

    fn open_file(&mut self, ask: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(own) = desk::own(&ask.root, cx) {
            let _ = own.update(cx, |own, window, cx| {
                window.activate_window();
                own.open(ask, window, cx);
            });
            return;
        }
        let model = self.model.read(cx);
        let mine =
            matches!(model.view, View::Session(_)) && folder(model).as_ref() == Some(&ask.root);
        let beside = self.run.read(cx).room_beside(window).filter(|_| mine && !model.viewing);
        if !model.viewing && !self.files.read(cx).is_focused(window, cx) {
            self.came_from = window.focused(cx);
        }
        self.files.update(cx, |files, cx| files.open(ask, beside, window, cx));
    }

    fn reopen(&mut self, _: &ReopenFile, window: &mut Window, cx: &mut Context<Self>) {
        match self.files.update(cx, |files, _| files.last_closed()) {
            Some((ask, place)) => {
                self.open_file(&ask, window, cx);
                self.files.update(cx, |files, cx| files.return_to(&ask, place, cx));
            }
            None => act(&self.model, cx, |m| m.inform(live!(viewer.nothing_closed))),
        }
    }

    fn may_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let leaves = self.farewell.update(cx, |farewell, cx| farewell.may_leave(window, cx));
        if !leaves {
            self.close_palette(window, cx);
        }
        leaves
    }

    pub fn one_less(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.farewell.update(cx, |farewell, cx| farewell.saved(window, cx));
    }

    fn seek(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if let Some(root) = self.explorer.read(cx).here(cx) {
            return self.serve(&root, wanted, window, cx);
        }
        self.projects.update(cx, |projects, cx| projects.ask(wanted, cx));
        act(&self.model, cx, Model::choose_project);
        window.focus(&self.rest(cx), cx);
    }

    fn serve(
        &mut self,
        root: &files::Root,
        wanted: Wanted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if wanted == Wanted::Window {
            return self.open_apart(root.clone(), window, cx);
        }
        self.explore(Some(root.clone()), window, cx, |explorer, window, cx| {
            let arrived = explorer.arrive(root, window, cx);
            match wanted {
                Wanted::Files if !arrived => explorer.enter(window, cx),
                Wanted::Files | Wanted::Window => {}
                Wanted::File => explorer.find_file(window, cx),
                Wanted::Text => explorer.find_text(window, cx),
                Wanted::Replace => explorer.replace_text(window, cx),
            }
        });
    }

    fn open_apart(&mut self, root: files::Root, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(own) = desk::own(&root, cx) {
            let _ = own.update(cx, |_, window, _| window.activate_window());
            return;
        }
        if self.opening.is_some() {
            return;
        }
        let model = self.model.clone();
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let opened = cx.update(|_, cx| {
                let settings = Settings::load();
                let frame = settings.files_window.unwrap_or(Frame::FILES);
                let open = desk::all(cx).len() - 1;
                let options = frame.options(Which::Files, "Stardust".into(), open, cx);
                let root = root.clone();
                cx.open_window(options, move |window, cx| {
                    frame.settle(window);
                    cx.new(|cx| FilesWindow::new(model, root, window, cx))
                })
            });
            let own = match opened {
                Ok(opened) => opened.await,
                Err(e) => Err(e),
            };
            let busy = |this: &mut Self, cx: &mut Context<Self>| {
                this.files.read(cx).is_busy(&root, Path::new(""))
            };
            while this.update(cx, busy).unwrap_or(false) {
                cx.background_executor().timer(BUSY).await;
            }
            let left = this.update_in(cx, |this, window, cx| {
                this.opening = None;
                match &own {
                    Ok(own) => this.hand_over(*own, &root, window, cx),
                    Err(e) => {
                        let e = format!("{e:#}");
                        act(&this.model, cx, |m| m.fail(live!(viewer.no_window, error = e)));
                    }
                }
            });
            if let (Err(_), Ok(own)) = (left, own) {
                let _ = own.update(cx, |_, window, _| window.remove_window());
            }
        }));
    }

    fn hand_over(
        &mut self,
        own: WindowHandle<FilesWindow>,
        root: &files::Root,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut moving = Some(self.files.update(cx, |files, cx| files.give(root, cx)));
        let files = own.update(cx, |own, window, cx| {
            moving.take().into_iter().for_each(|moving| own.receive(moving, window, cx));
            own.files().clone()
        });
        if let Some(moving) = moving {
            return self.files.update(cx, |files, cx| files.receive(moving, window, cx));
        }
        if let Ok(files) = files {
            self.farewell.update(cx, |farewell, cx| farewell.follow(&files, window, cx));
        }
        let here = self.explorer.read(cx).here(cx).as_ref() == Some(root);
        act(&self.model, cx, |m| {
            if folder(m).as_ref() == Some(root) {
                m.close_beside();
            }
            if m.viewing && here {
                m.back();
            }
        });
        window.focus(&self.rest(cx), cx);
    }

    fn explore(
        &mut self,
        root: Option<files::Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Explorer, &mut Window, &mut Context<Explorer>),
    ) {
        self.close_palette(window, cx);
        match root.and_then(|root| desk::own(&root, cx)) {
            Some(own) => {
                let _ = own.update(cx, |own, window, cx| {
                    window.activate_window();
                    own.explorer().update(cx, |explorer, cx| run(explorer, window, cx));
                });
            }
            None => self.explorer.update(cx, |explorer, cx| run(explorer, window, cx)),
        }
    }

    pub fn ask_from(
        &mut self,
        ask: &AskAgent,
        root: &files::Root,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.model.read(cx);
        let apart = session_in(model, root).filter(|session| !session.archived);
        let open = match model.view {
            View::Session(id) if folder(model).as_ref() == Some(root) => Some(id),
            _ => None,
        };
        let session = open.or(apart.map(|session| session.id));
        self.propose(session, ask.text.clone(), window, cx);
    }

    fn propose(
        &mut self,
        session: Option<SessionId>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match session {
            Some(id) if self.model.read(cx).on(View::Session(id)) => {}
            Some(id) => act(&self.model, cx, |m| m.open_session(id)),
            None => self.new_session(&NewSession, window, cx),
        }
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| match session {
                Some(_) => this.run.update(cx, |run, cx| run.write(&text, window, cx)),
                None => this.start.update(cx, |start, cx| start.write(&text, cx)),
            });
        });
    }

    fn show_findings(&mut self, ask: &ShowFindings, window: &mut Window, cx: &mut Context<Self>) {
        let (id, model) = (ask.0, self.model.read(cx));
        let worktree = model.session(id).and_then(|session| model.worktree(session.worktree));
        if let Some(root) = worktree.map(|worktree| files::Root::new(&worktree.path)) {
            self.explore(Some(root.clone()), window, cx, |explorer, window, cx| {
                explorer.show_findings(&root, id, window, cx);
            });
        }
    }

    fn review(&mut self, _: &ReviewSession, _: &mut Window, cx: &mut Context<Self>) {
        if let View::Session(id) = self.model.read(cx).view {
            reviews(&self.model, cx).update(cx, |reviews, cx| reviews.ask(id, cx));
        }
    }

    fn fix_findings(&mut self, _: &FixFindings, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        if let View::Session(id) = self.model.read(cx).view
            && let Some(text) = reviews(&self.model, cx).read(cx).to_fix(id)
        {
            self.propose(Some(id), text, window, cx);
        }
    }

    fn choose_security(&mut self, _: &ChooseSecurity, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.run.update(cx, |run, cx| run.show_security(window, cx));
    }

    pub fn bring_files(&mut self, ask: &BringFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let narrow = self.run.read(cx).room_beside(window).is_none();
        match &ask.to {
            To::Session(id) => act(&self.model, cx, |m| {
                m.talk_to(*id);
                if narrow {
                    m.close_beside();
                }
            }),
            To::New(repo) => {
                act(&self.model, cx, |m| {
                    m.read_backends();
                    m.show(View::NewSession);
                });
                self.start.update(cx, |start, cx| start.go_to(repo, window, cx));
            }
        }
        let (this, ask) = (cx.weak_entity(), ask.clone());
        window.defer(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| match ask.to {
                To::Session(_) => this.run.update(cx, |run, cx| run.attach(ask.paths, window, cx)),
                To::New(_) => this.start.update(cx, |start, cx| start.attach(ask.paths, cx)),
            });
        });
    }

    fn find_in_talk(&mut self, _: &FindInTalk, window: &mut Window, cx: &mut Context<Self>) {
        if !self.run.read(cx).talks(window, cx) {
            return cx.propagate();
        }
        let from = window.focused(cx).filter(|from| *from != self.focus);
        self.run.update(cx, |run, cx| run.show_find(from, window, cx));
    }

    fn new_session(&mut self, _: &NewSession, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        let from = self.model.read(cx).view;
        let (place, mode) = act(&self.model, cx, |m| (m.place.take(), m.carried.take()));
        act(&self.model, cx, |m| {
            m.read_backends();
            m.show(View::NewSession)
        });
        self.start.update(cx, |start, cx| match from {
            _ if place.is_some() => start.choose_worktree(place, mode, window, cx),
            View::Project(id) => start.choose_project(id, window, cx),
            _ => start.enter(window, cx),
        });
    }

    fn new_project(&mut self, _: &NewProject, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        self.show(View::NewProject, cx);
        self.project.update(cx, |project, cx| project.focus(window, cx));
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.farewell.update(cx, |farewell, cx| farewell.stay(cx)) {
            return;
        }
        if self.warner.update(cx, |warner, cx| warner.withdraw(window, cx)) {
            return;
        }
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        if self.sign_in.is_some() {
            return self.close_sign_in(window, cx);
        }
        if self.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx))
            || self.manager.update(cx, |manager, cx| manager.withdraw(window, cx))
        {
            return;
        }
        let reading = self.files.read(cx).is_focused(window, cx);
        if !reading && self.run.update(cx, |run, cx| run.hide_find(window, cx)) {
            return;
        }
        let model = self.model.read(cx);
        let idle = self.focus.is_focused(window);
        let beside = model.file_beside().is_some() && (reading || idle);
        let told = model.notice.is_some() && desk::is_told(window, cx);
        if beside && told {
            return act(&self.model, cx, Model::dismiss_notice);
        }
        let leaving = beside || (model.viewing && !told && !model.has_chosen());
        let focus = self.came_from.take_if(|_| leaving);
        act(&self.model, cx, |m| match told {
            true => m.dismiss_notice(),
            false if beside => m.close_beside(),
            false => m.back(),
        });
        window.focus(&focus.unwrap_or_else(|| self.rest(cx)), cx);
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_leave(window, cx) {
            frame::close(Which::Main, window, cx);
        }
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| m.show(view));
    }

    fn banner(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let model = self.model.read(cx);
        let (replaced, asks) = (model.replaced, model.asks_restart);
        let outdated = model.status == Status::Outdated;
        let (color, text) = match &model.status {
            Status::Online if !replaced => return None,
            Status::Online if asks => (COLOR_SEMANTIC_CHECKPOINT, t!(service.stops).to_owned()),
            Status::Online => (COLOR_ACCENT_CERENKOV, t!(service.replaced_banner).to_owned()),
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, t!(service.outdated_banner).to_owned()),
            Status::Connecting => (COLOR_ACCENT_CERENKOV, t!(service.connecting_banner).to_owned()),
            Status::Offline(reason) => {
                (COLOR_SEMANTIC_FAULT, t!(service.offline_banner, reason = reason))
            }
        };
        let look = if outdated { Look::Solid(COLOR_ACCENT_CERENKOV) } else { Look::Soft };
        let restart =
            (outdated || replaced).then(|| service::restart(&self.model, asks, look, true));
        let model = self.model.clone();
        let close = (replaced && !asks).then(|| {
            dismiss("dismiss-replaced")
                .on_click(move |_, _, cx| act(&model, cx, Model::dismiss_replaced))
        });
        Some(
            div()
                .flex_none()
                .mx(px(FRAME))
                .mb(px(FRAME))
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .gap_2p5()
                .rounded(px(RADIUS_PANEL_CONTROL))
                .bg(fade(color, 0.12))
                .child(dot(color))
                .child(div().min_w_0().flex_1().child(text))
                .children(restart)
                .children(close),
        )
    }
}

pub fn notice(model: &Entity<Model>, cx: &App) -> Option<impl IntoElement + use<>> {
    let notice = model.read(cx).notice.clone()?;
    let model = model.clone();
    let close = dismiss("dismiss").on_click(move |_, _, cx| act(&model, cx, Model::dismiss_notice));
    let card = if notice.error {
        fault(&notice.text.to_string())
    } else {
        div()
            .py_1p5()
            .pl_3p5()
            .pr_1p5()
            .flex()
            .items_center()
            .gap_2p5()
            .child(glyph("check", 16., COLOR_SEMANTIC_VERIFIED))
            .child(div().min_w_0().line_clamp(5).child(notice.text.to_string()))
    };
    Some(
        div()
            .absolute()
            .bottom(px(LAYOUT_STATUS_BAR_HEIGHT_PX + 16.))
            .left_0()
            .right_0()
            .px_6()
            .flex()
            .justify_center()
            .child(
                floating()
                    .occlude()
                    .max_w(px(640.))
                    .rounded(px(RADIUS_NODE_CARD))
                    .child(card.child(close)),
            ),
    )
}

pub fn overlay(
    child: impl IntoElement,
    window: &Window,
    away: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Div {
    titlebar::rounded(div(), window)
        .absolute()
        .size_full()
        .top_0()
        .left_0()
        .occlude()
        .bg(fade(COLOR_SURFACE_VOID, 0.6))
        .flex()
        .justify_center()
        .items_start()
        .px_6()
        .pt(px(96.))
        .on_mouse_down(MouseButton::Left, away)
        .child(
            div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(child),
        )
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fill = || StyleRefinement::default().size_full();
        let Model { view, viewing, .. } = *self.model.read(cx);
        let choosing = self.model.read(cx).is_choosing();
        let center = match view {
            _ if choosing => self.projects.clone().cached(fill()).into_any_element(),
            _ if viewing => desk::bench(&self.explorer, &self.files, window, cx).into_any_element(),
            View::Welcome => self.welcome.clone().cached(fill()).into_any_element(),
            View::Home => self.home.clone().cached(fill()).into_any_element(),
            View::Work => self.work.clone().cached(fill()).into_any_element(),
            View::Workflow | View::Session(_) | View::External(_) | View::Watched(_) => {
                self.run.clone().cached(fill()).into_any_element()
            }
            View::Project(_) | View::NewProject => {
                self.project.clone().cached(fill()).into_any_element()
            }
            View::Settings => self.settings.clone().cached(fill()).into_any_element(),
            View::Stardome => self.stardome.clone().cached(fill()).into_any_element(),
            View::NewSession => self.start.clone().cached(fill()).into_any_element(),
        };
        let palette = self.palette.as_ref().map(|(p, _)| p.clone().into_any_element());
        let sign_in = self.sign_in.as_ref().map(|(s, _)| s.clone().into_any_element());
        let farewell = self.farewell.update(cx, |farewell, cx| farewell.asked(cx));
        let farewell = farewell.map(IntoElement::into_any_element);
        let warning = self.warner.update(cx, |warner, cx| warner.asked(cx));
        let warning = warning.map(IntoElement::into_any_element);
        let question = self.explorer.update(cx, |explorer, cx| explorer.asked(cx));
        let question = question.or(self.manager.update(cx, |manager, cx| manager.asked(cx)));
        let question = question.map(IntoElement::into_any_element);
        let away = cx.listener(|this, _, window, cx| match this.palette.is_some() {
            _ if this.warner.update(cx, |warner, cx| warner.withdraw(window, cx)) => {}
            true => this.close_palette(window, cx),
            false => {
                this.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx));
                this.manager.update(cx, |manager, cx| manager.withdraw(window, cx));
            }
        });
        let asked = farewell.or(warning).or(palette).or(sign_in).or(question);
        let modal = asked.map(|asked| overlay(asked, window, away));
        let told = desk::is_told(window, cx).then(|| notice(&self.model, cx)).flatten();
        let row = |height: f32| div().h(px(height)).flex_none();
        let column = |width: f32| div().w(px(width)).flex_none().h_full();
        let content = div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::open_sign_in))
            .on_action(cx.listener(Self::open_file))
            .on_action(cx.listener(Self::reopen))
            .on_action(cx.listener(|this, ask: &AskAgent, window, cx| {
                this.ask_from(ask, &ask.root, window, cx);
            }))
            .on_action(cx.listener(Self::bring_files))
            .on_action(cx.listener(Self::show_findings))
            .on_action(cx.listener(Self::review))
            .on_action(cx.listener(Self::find_in_talk))
            .on_action(cx.listener(Self::fix_findings))
            .on_action(cx.listener(Self::choose_security))
            .on_action(cx.listener(Self::choose_mode))
            .on_action(cx.listener(Self::switch_mode))
            .on_action(cx.listener(Self::new_session))
            .on_action(cx.listener(Self::new_project))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &ShowHome, _, cx| this.show(View::Home, cx)))
            .on_action(cx.listener(|this, _: &ShowWork, _, cx| this.show(View::Work, cx)))
            .on_action(
                cx.listener(|this, _: &ShowSettings, window, cx| this.show_settings(window, cx)),
            )
            .on_action(cx.listener(Self::open_in_editor))
            .on_action(cx.listener(|this, _: &OpenFolderInEditor, _, cx| {
                editor::open_place(None, this.place(cx), &this.model, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowStardome, _, cx| {
                this.show(View::Stardome, cx);
                this.stardome.update(cx, |stardome, cx| stardome.enter(cx));
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.seek(Wanted::Files, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindFile, window, cx| {
                this.seek(Wanted::File, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindText, window, cx| {
                this.seek(Wanted::Text, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplaceText, window, cx| {
                this.seek(Wanted::Replace, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWindow, window, cx| {
                this.seek(Wanted::Window, window, cx);
            }))
            .on_action(cx.listener(|this, ask: &OpenFolder, window, cx| {
                this.explore(Some(ask.root.clone()), window, cx, |explorer, window, cx| {
                    explorer.open_folder(ask, window, cx)
                })
            }))
            .on_action(cx.listener(|this, ask: &ShowInTree, window, cx| {
                this.explore(Some(ask.root.clone()), window, cx, |explorer, window, cx| {
                    explorer.show_file(ask, window, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &ShowGraph, _, cx| this.show(View::Workflow, cx)))
            .on_action(cx.listener(|this, _: &ToggleChanges, window, cx| {
                this.run.update(cx, |run, cx| run.toggle_changes(window, cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleEvents, _, cx| {
                act(&this.model, cx, |m| m.toggle_dock(DockTab::Events))
            }))
            .on_action(cx.listener(|this, _: &ToggleProject, _, cx| {
                act(&this.model, cx, |m| m.toggle_dock(DockTab::Project))
            }))
            .on_action(cx.listener(|this, _: &ToggleTerminal, window, cx| {
                this.terminals.update(cx, |all, cx| all.toggle(window, cx))
            }))
            .on_action(cx.listener(|this, _: &TogglePanel, window, cx| {
                this.terminals.update(cx, |all, cx| all.toggle_panel(window, cx))
            }))
            .on_action(cx.listener(|this, _: &terminals::New, window, cx| {
                this.terminals.update(cx, |all, cx| all.open(window, cx))
            }))
            .on_action(cx.listener(|this, _: &terminals::Close, _, cx| {
                this.terminals.update(cx, |all, cx| all.close_shown(cx))
            }))
            .on_action(cx.listener(|this, _: &terminals::Next, window, cx| {
                this.terminals.update(cx, |all, cx| all.step(1, window, cx))
            }))
            .on_action(cx.listener(|this, _: &terminals::Previous, window, cx| {
                this.terminals.update(cx, |all, cx| all.step(-1, window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &StartProject, _, cx| {
                    act(&this.model, cx, Model::start_here)
                }),
            )
            .on_action(
                cx.listener(|this, _: &StopProject, _, cx| act(&this.model, cx, Model::stop_here)),
            )
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(COLOR_SURFACE_VOID)
            .text_color(COLOR_TEXT_PRIMARY)
            .text_size(TEXT)
            .line_height(LINE)
            .font_family(sans())
            .map(|d| {
                if view == View::Welcome && !viewing {
                    return d.child(center);
                }
                d.child(row(LAYOUT_TITLEBAR_HEIGHT_PX).child(self.top.clone().cached(fill())))
                    .children(self.banner(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                column(LAYOUT_SIDEBAR_WIDTH_PX)
                                    .child(self.sidebar.clone().cached(fill())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pr(px(FRAME))
                                    .flex()
                                    .flex_col()
                                    .child(sheet().flex_1().min_h_0().child(center))
                                    .child(self.dock.clone()),
                            ),
                    )
                    .child(
                        row(LAYOUT_STATUS_BAR_HEIGHT_PX).child(self.status.clone().cached(fill())),
                    )
            })
            .children(told)
            .children(modal);
        titlebar::framed(content, window)
    }
}

pub fn sheet() -> Div {
    card().bg(COLOR_SURFACE_CHROME)
}

pub fn center_width(window: &Window) -> f32 {
    titlebar::inner_width(window) - LAYOUT_SIDEBAR_WIDTH_PX - FRAME - 2.
}

struct TopBar {
    model: Entity<Model>,
}

impl TopBar {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SYSTEM | Changes::STATUS, cx);
        Self { model }
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let [left, right] =
            [Side::Left, Side::Right].map(|side| titlebar::controls(side, window, cx));
        let bar = titlebar::bar(window, cx);
        let model = self.model.read(cx);
        let (color, connection) = match model.status {
            Status::Online => (COLOR_SEMANTIC_VERIFIED, t!(service.online)),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, t!(service.connecting_short)),
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, t!(service.needs_restart)),
            Status::Offline(_) => (COLOR_SEMANTIC_FAULT, t!(service.offline)),
        };
        bar.size_full()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .children(left)
                    .child(titlebar::signature()),
            )
            .child(
                button("palette", "", Look::Soft, true)
                    .occlude()
                    .aria_label(t!(nav.search_label))
                    .w(px(420.))
                    .flex_shrink(1.)
                    .min_w_0()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(COLOR_TEXT_MUTED)
                    .child(glyph("search", 15., COLOR_TEXT_MUTED))
                    .child(div().flex_1().min_w_0().truncate().child(t!(nav.search_hint)))
                    .child(keys(shortcut(&OpenPalette, cx)))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_color(COLOR_TEXT_MUTED)
                            .child(dot(color))
                            .child(connection),
                    )
                    .children(right),
            )
    }
}

struct StatusBar {
    model: Entity<Model>,
    terminals: Entity<Terminals>,
    limits: Entity<Limits>,
    monitor: Entity<Monitor>,
}

impl StatusBar {
    fn new(model: Entity<Model>, terminals: Entity<Terminals>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::DOCK | Changes::VIEW | Changes::SESSIONS | Changes::PROJECTS;
        watch(&model, mask, cx);
        let limits = cx.new(|cx| Limits::new(model.clone(), cx));
        let monitor = cx.new(|_| Monitor::new(model.clone()));
        Self { model, terminals, limits, monitor }
    }
}

fn status_tab(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    tip: String,
    enabled: bool,
    shown: bool,
) -> Stateful<Div> {
    keeps_focus(button(id, "", Look::Ghost, enabled))
        .aria_label(label)
        .h(px(24.))
        .px_2()
        .rounded(px(RADIUS_BADGE))
        .text_size(SMALL)
        .when(shown, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
        .child(glyph(icon, 14., if shown { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED }))
        .child(label)
        .tooltip(move |_, cx| tip_view(tip.clone().into(), cx))
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let here = model.owner_here().is_some();
        let dock = model.dock();
        let shown_events = dock == Some(DockTab::Events);
        let shown = matches!(dock, Some(DockTab::Terminal(_)));
        let tip = |label: &str, action: &dyn Action| [label, &shortcut(action, cx)].join("  ");
        let events = tip(t!(palette.events), &ToggleEvents);
        let tip = match here {
            true => tip(t!(palette.terminal), &ToggleTerminal),
            false => t!(terminal.no_place).into(),
        };
        let terminals = self.terminals.clone();
        div()
            .size_full()
            .pl_2()
            .pr_2()
            .flex()
            .items_center()
            .gap_2()
            .text_size(SMALL)
            .text_color(COLOR_SYNTAX_COMMENT)
            .child(
                status_tab("events", "activity", t!(events.title), events, true, shown_events)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleEvents), cx)),
            )
            .child(status_tab("terminal", "terminal", t!(terminal.title), tip, here, shown).when(
                here,
                |b| {
                    b.on_click(move |_, window, cx| {
                        terminals.update(cx, |all, cx| all.switch(window, cx));
                    })
                },
            ))
            .child(div().flex_1())
            .child(self.limits.clone())
            .child(self.monitor.clone())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
