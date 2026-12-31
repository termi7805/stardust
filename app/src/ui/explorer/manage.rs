use std::path::{Path, PathBuf};

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, Pixels, Point,
    ScrollStrategy, Stateful, StyleRefinement, Subscription, Window, div, prelude::*,
};
use stardust_system::trash;
use stardust_texts::t;

use super::{
    Discard, Explorer, NAME_CHARS, Refresh, Rename, Restaged, agent_in,
    attach_menu::{Ask as Attaching, AttachMenu},
    name, worktree,
};
use crate::{
    editors,
    files::{Clash, Kind, Order, Root, Trouble, check_name},
    git::Change,
    text::{Live, clean, live},
    theme::*,
    tree::{Row, What},
    ui::{
        Confirm, FocusNext, FocusPrevious, OpenInEditor, act,
        context_menu::{Choice, Closed, ContextMenu},
        desk,
        drag::{Dragged, draggable},
        editor,
        file_changes::{self, FileChanges},
        input::{Changed, Copy, Cut, Paste, TextInput},
        shortcuts::shortcut,
        widgets::*,
    },
};

const QUESTION_W: f32 = 440.;

pub struct Held {
    root: Root,
    path: PathBuf,
    cut: bool,
}

enum Named {
    Old(PathBuf),
    New(PathBuf, Kind),
}

pub struct Naming {
    what: Named,
    input: Entity<TextInput>,
    seated: bool,
    _events: [Subscription; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Trash,
    Forever,
    Shift,
    Drop,
    Taken,
}

pub struct Question {
    ask: Ask,
    order: Order,
    no: FocusHandle,
    both: FocusHandle,
    yes: FocusHandle,
}

pub struct Failed {
    order: Order,
    why: Trouble,
}

#[derive(Default)]
pub struct Manage {
    pub menu: Option<(Entity<ContextMenu>, Subscription)>,
    pub attaching: Option<(Entity<AttachMenu>, PathBuf, Subscription)>,
    pub compared: Option<(Entity<FileChanges>, PathBuf, Subscription)>,
    pub naming: Option<Naming>,
    pub question: Option<Question>,
    pub failed: Option<Failed>,
    pub within: Option<PathBuf>,
    held: Option<Held>,
    working: bool,
}

type Run = fn(&mut Explorer, &Path, &mut Window, &mut Context<Explorer>);

impl Failed {
    fn text(&self) -> String {
        let (name, why) = (name(self.order.about()), &self.why);
        match &self.order {
            Order::Make { .. } => t!(explorer.not_made, name = name, why = why),
            Order::Rename { .. } => t!(explorer.not_renamed, name = name, why = why),
            Order::Move { .. } => t!(explorer.not_moved, name = name, why = why),
            Order::Copy { .. } => t!(explorer.not_copied, name = name, why = why),
            Order::Discard { .. } | Order::Erase { .. } => {
                t!(explorer.not_deleted, name = name, why = why)
            }
        }
    }
}

impl Explorer {
    pub fn compared(&self) -> Option<Entity<FileChanges>> {
        self.manage.compared.as_ref().map(|(changes, ..)| changes.clone())
    }

    fn target(&self, cx: &Context<Self>) -> Option<PathBuf> {
        match self.searching(cx) {
            true => self.search.hits.get(self.search.picked).cloned(),
            false => Some(self.tree.rows[self.tree.selected()?].path.clone()),
        }
    }

    fn is_folder(&self, path: &Path) -> bool {
        let row = self.tree.find(path).map(|ix| &self.tree.rows[ix]);
        path == Path::new("") || row.is_some_and(Row::is_folder)
    }

    fn is_gone(&self, path: &Path) -> bool {
        self.tree.change(path) == Some(Change::Deleted)
    }

    fn agent_here(&self, cx: &Context<Self>) -> bool {
        self.root.as_ref().is_some_and(|root| agent_in(self.desk.model.read(cx), root))
    }

    pub(super) fn is_cut(&self, path: &Path) -> bool {
        let held = self.manage.held.as_ref();
        held.is_some_and(|h| h.cut && self.root.as_ref() == Some(&h.root) && path == h.path)
    }

    pub(super) fn show_menu(
        &mut self,
        path: &Path,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.root.is_none() {
            return;
        }
        let groups = self.choices(path, at, cx);
        let menu = ContextMenu::open(at, groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.manage.menu = None;
            cx.notify();
        });
        self.manage.menu = Some((menu, closed));
        cx.notify();
    }

    pub(super) fn show_menu_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.target(cx).unwrap_or_default();
        self.show_menu(&path, self.spot.get(), window, cx);
    }

    pub fn attach(
        &mut self,
        path: &Path,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else { return };
        let ask = Attaching { path: root.join(path), root, apart: self.desk.is_own(), at };
        let menu = AttachMenu::open(self.desk.model.clone(), ask, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.manage.attaching = None;
            cx.notify();
        });
        self.manage.attaching = Some((menu, path.to_owned(), closed));
        cx.notify();
    }

    pub(super) fn is_attaching(&self, path: &Path) -> bool {
        self.manage.attaching.as_ref().is_some_and(|(_, of, _)| of == path)
    }

    fn choices(&self, path: &Path, at: Point<Pixels>, cx: &mut Context<Self>) -> Vec<Vec<Choice>> {
        let row = self.tree.find(path).map(|ix| &self.tree.rows[ix].what);
        let (kind, ignored) = match row {
            _ if path == Path::new("") => (Kind::Folder, false),
            Some(What::Entry { kind, ignored, .. }) => (*kind, *ignored),
            _ => (Kind::File, false),
        };
        let (gone, changed) = (self.is_gone(path), self.tree.change(path).is_some());
        let (folder, file) = (kind == Kind::Folder, kind == Kind::File && !gone);
        let ready = !self.manage.working && !gone;
        let held = self.manage.held.as_ref();
        let pastes = ready && held.is_some_and(|held| Some(&held.root) == self.root.as_ref());
        let choice = |icon, label, run: Run| {
            let (this, path) = (cx.weak_entity(), path.to_owned());
            Choice::new(icon, label, move |window, cx| {
                let _ = this.update(cx, |this, cx| run(this, &path, window, cx));
            })
        };
        let new = |kind_is_folder: bool| match kind_is_folder {
            true => choice("folder", t!(explorer.new_folder), |this, path, window, cx| {
                this.create(path, Kind::Folder, window, cx)
            }),
            false => choice("file", t!(explorer.new_file), |this, path, window, cx| {
                this.create(path, Kind::File, window, cx)
            }),
        };
        let paste = choice("paste", t!(explorer.paste), Self::paste)
            .keys(shortcut(&Paste, cx))
            .enabled(pastes);
        let outside =
            choice("code", t!(editor.open), |this, path, _, cx| this.edit_outside(path, cx))
                .keys(shortcut(&OpenInEditor, cx))
                .enabled(!gone);
        let make = || vec![new(false).enabled(ready), new(true).enabled(ready)];
        if path == Path::new("") {
            let refresh = choice("refresh", t!(explorer.reread), |this, _, _, cx| this.refresh(cx));
            let refresh = refresh.keys(shortcut(&Refresh, cx));
            return vec![make(), vec![paste], vec![outside, refresh]];
        }
        let open = choice("link", t!(explorer.open), Self::open_it).enabled(file || folder);
        let (this, attached) = (cx.weak_entity(), path.to_owned());
        let attach = Choice::new("plus", t!(attach.to_session), move |window, cx| {
            let _ = this.update(cx, |this, cx| this.attach(&attached, at, window, cx));
        });
        let mut first = vec![open, attach.enabled(file || folder && !gone)];
        if !folder && changed {
            first.push(choice("edit", t!(explorer.see_changes), Self::compare));
        }
        let mut inside = vec![];
        if folder {
            inside = make();
            let find = choice("search", t!(explorer.find_within), |this, path, window, cx| {
                this.manage.within = Some(path.to_owned());
                this.find_file(window, cx);
                this.find(window, cx);
            });
            inside.push(find.enabled(!ignored));
            let find = choice("search", t!(explorer.find_text_within), |this, path, window, cx| {
                this.contents.update(cx, |contents, cx| contents.within(path, cx));
                this.find_text(window, cx);
            });
            inside.push(find.enabled(!ignored));
        }
        let clip = vec![
            choice("cut", t!(explorer.cut_it), |this, path, _, cx| this.pick_up(path, true, cx))
                .keys(shortcut(&Cut, cx))
                .enabled(ready),
            choice("copy", t!(explorer.copy), |this, path, _, cx| this.pick_up(path, false, cx))
                .keys(shortcut(&Copy, cx))
                .enabled(ready),
            paste,
            choice("duplicate", t!(explorer.duplicate), |this, path, window, cx| {
                let into = path.parent().unwrap_or(Path::new("")).to_owned();
                let order = Order::Copy { from: path.to_owned(), into, clash: Clash::Both };
                this.start(order, window, cx);
            })
            .enabled(ready),
        ];
        let paths = vec![
            choice("copy", t!(explorer.copy_path), |this, path, _, cx| {
                let whole = this.root.as_ref().map(|root| root.join(path));
                this.tell_path(&whole.unwrap_or_default(), cx);
            }),
            choice("copy", t!(explorer.copy_relative), |this, path, _, cx| {
                this.tell_path(path, cx)
            }),
            choice("files", t!(explorer.reveal), |this, path, _, cx| {
                if let Some(root) = &this.root {
                    cx.reveal_path(&root.join(path));
                }
            })
            .enabled(!gone),
            outside,
        ];
        let last = vec![
            choice("edit", t!(explorer.rename), Self::rename)
                .keys(shortcut(&Rename, cx))
                .enabled(ready),
            choice("trash", t!(explorer.delete), Self::discard)
                .keys(shortcut(&Discard, cx))
                .enabled(ready),
        ];
        vec![first, inside, clip, paths, last]
    }

    fn open_it(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match self.tree.find(path).filter(|_| !self.searching(cx)) {
            Some(ix) => self.press(ix, window, cx),
            None => self.open(path.to_owned(), window, cx),
        }
    }

    fn edit_outside(&self, path: &Path, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            editor::open(editors::Ask::new(root, path.into(), None), &self.desk.model, cx);
        }
    }

    pub(super) fn edit_target_outside(&self, cx: &mut Context<Self>) {
        self.edit_outside(&self.target(cx).unwrap_or_default(), cx);
    }

    fn tell_path(&self, path: &Path, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
        act(&self.desk.model, cx, |m| m.inform(live!(session.path_copied)));
    }

    fn compare(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let model = self.desk.model.read(cx);
        let base = worktree(model, &root).filter(|w| !w.in_place).map(|w| w.base.clone());
        let (is_new, file) = (self.tree.change(path) == Some(Change::New), path.to_owned());
        let desk = self.desk.clone();
        let changes = cx.new(|cx| FileChanges::new(desk, root, file, base, is_new, window, cx));
        let closed =
            cx.subscribe_in(&changes, window, |this, _, _: &file_changes::Closed, window, cx| {
                this.stop_comparing(cx);
                window.focus(&this.focus, cx);
            });
        window.focus(&changes.focus_handle(cx), cx);
        self.manage.compared = Some((changes, path.to_owned(), closed));
        cx.emit(Restaged);
    }

    pub(super) fn stop_comparing(&mut self, cx: &mut Context<Self>) {
        if self.manage.compared.take().is_some() {
            cx.emit(Restaged);
        }
    }

    fn pick_up(&mut self, path: &Path, cut: bool, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone().filter(|_| !self.is_gone(path)) {
            self.manage.held = Some(Held { root, path: path.to_owned(), cut });
            cx.notify();
        }
    }

    fn paste(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.manage.held.as_ref().filter(|held| Some(&held.root) == self.root.as_ref());
        let Some(held) = held else { return };
        let into = if self.is_folder(path) { Some(path) } else { path.parent() };
        let (from, into) = (held.path.clone(), into.unwrap_or(Path::new("")).to_owned());
        let order = match held.cut {
            true => Order::Move { from, into, clash: Clash::Ask },
            false => Order::Copy { from, into, clash: Clash::Ask },
        };
        self.submit(order, window, cx);
    }

    pub(super) fn carried(&self, line: Stateful<Div>, path: &Path) -> Stateful<Div> {
        let Some(root) = self.root.clone().filter(|_| !self.is_gone(path)) else { return line };
        let folder = self.is_folder(path);
        let path = path.to_owned();
        draggable(line, Dragged { root, path, folder })
    }

    pub(super) fn lands<E: InteractiveElement>(
        &self,
        place: E,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> E {
        let into = if self.is_folder(path) { Some(path) } else { path.parent() };
        let into = into.unwrap_or(Path::new("")).to_owned();
        let (root, to) = (self.root.clone(), into.clone());
        let lit = if path == Path::new("") { 0.03 } else { 0.16 };
        place
            .drag_over(move |style: StyleRefinement, dragged: &Dragged, _, _| {
                match root.as_ref() == Some(&dragged.root) && moves(&dragged.path, &to) {
                    true => style.bg(fade(COLOR_ACCENT_CERENKOV, lit)),
                    false => style,
                }
            })
            .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
                let here = this.root.as_ref() == Some(&dragged.root);
                if here && moves(&dragged.path, &into) && !this.manage.working {
                    let (from, into) = (dragged.path.clone(), into.clone());
                    this.ask(Ask::Drop, Order::Move { from, into, clash: Clash::Ask }, window, cx);
                }
            }))
    }

    fn dropped_text(&self, order: &Order) -> String {
        let Order::Move { from, into, .. } = order else { return String::new() };
        let root = self.root.as_ref().map(Root::path).unwrap_or(into);
        let into = if into == Path::new("") { root } else { into };
        t!(explorer.ask_drop, name = name(from), folder = name(into))
    }

    fn discard(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_gone(path) && !self.manage.working {
            self.ask(Ask::Trash, Order::Discard { path: path.to_owned() }, window, cx);
        }
    }

    pub(super) fn on_target(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        if self.manage.naming.is_none()
            && let Some(path) = self.target(cx)
        {
            run(self, &path, window, cx);
        }
    }

    pub(super) fn cut_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_target(|this, path, _, cx| this.pick_up(path, true, cx), window, cx);
    }

    pub(super) fn copy_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_target(|this, path, _, cx| this.pick_up(path, false, cx), window, cx);
    }

    pub(super) fn paste_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.manage.naming.is_none() {
            let path = self.target(cx).unwrap_or_default();
            self.paste(&path, window, cx);
        }
    }

    pub(super) fn rename_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_target(Self::rename, window, cx);
    }

    pub(super) fn discard_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_target(Self::discard, window, cx);
    }

    fn rename(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_gone(path) || self.manage.working {
            return;
        }
        if self.searching(cx)
            && let Some(root) = self.root.clone()
        {
            self.reveal(&root, path, false, window, cx);
        }
        self.name(Named::Old(path.to_owned()), window, cx);
    }

    fn create(&mut self, folder: &Path, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(window, cx);
        self.name(Named::New(folder.to_owned(), kind), window, cx);
    }

    fn name(&mut self, what: Named, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new(|| t!(common.name), 1, cx).bare());
        if let Named::Old(path) = &what {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let stem = Path::new(&name).file_stem().filter(|_| !self.is_folder(path));
            let end = stem.map_or(name.len(), |stem| stem.len());
            input.update(cx, |input, cx| {
                input.set_text(name, cx);
                input.select(0..end, cx);
            });
        }
        let changed = cx.subscribe(&input, |this, _, _: &Changed, cx| {
            this.manage.failed = None;
            cx.notify();
        });
        let left = cx.on_blur(&input.focus_handle(cx), window, |this, window, cx| {
            if window.is_window_active() && !this.manage.working {
                this.stop_naming(cx);
            }
        });
        self.tree.make_room(match &what {
            Named::Old(_) => None,
            Named::New(folder, kind) => Some((folder.clone(), *kind)),
        });
        (self.manage.failed, self.manage.question) = (None, None);
        self.manage.naming = Some(Naming { what, input, seated: false, _events: [changed, left] });
        self.fetch(cx);
        self.follow_name();
        cx.notify();
    }

    fn name_row(&self) -> Option<usize> {
        match &self.manage.naming.as_ref()?.what {
            Named::Old(path) => self.tree.find(path),
            Named::New(..) => self.tree.fresh_row(),
        }
    }

    pub(super) fn follow_name(&mut self) {
        if let Some(Naming { what: Named::New(folder, _), .. }) = &self.manage.naming
            && self.tree.trouble(folder).is_some()
        {
            self.manage.naming = None;
            self.tree.make_room(None);
        }
        let waiting = self.manage.naming.as_ref().is_some_and(|naming| !naming.seated);
        if let Some(ix) = self.name_row().filter(|_| waiting) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn seat_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.name_row().is_some();
        if let Some(naming) = self.manage.naming.as_mut().filter(|n| there && !n.seated) {
            naming.seated = true;
            let focus = naming.input.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
    }

    pub(super) fn stop_naming(&mut self, cx: &mut Context<Self>) {
        self.manage.naming = None;
        self.manage.failed = None;
        self.tree.make_room(None);
        cx.notify();
    }

    pub(super) fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = self.manage.naming.as_ref().filter(|_| !self.manage.working) else {
            return;
        };
        let text = naming.input.read(cx).text().to_owned();
        let same =
            |path: &Path| path.file_name().is_some_and(|name| name.to_string_lossy() == text);
        let (order, idle) = match &naming.what {
            Named::Old(path) => {
                let to = || path.with_file_name(&text);
                (Order::Rename { from: path.clone(), to: to() }, same(path))
            }
            Named::New(folder, kind) => {
                let folder_too = *kind == Kind::Folder;
                (Order::Make { path: folder.join(&text), folder: folder_too }, text.is_empty())
            }
        };
        if idle {
            self.stop_naming(cx);
            return window.focus(&self.focus, cx);
        }
        match check_name(text.as_ref(), cfg!(windows)) {
            Ok(()) => self.submit(order, window, cx),
            Err(why) => {
                self.manage.failed = Some(Failed { order, why });
                cx.notify();
            }
        }
    }

    fn submit(&mut self, order: Order, window: &mut Window, cx: &mut Context<Self>) {
        match order.leaves().is_some() && self.agent_here(cx) {
            true => self.ask(Ask::Shift, order, window, cx),
            false => self.start(order, window, cx),
        }
    }

    fn ask(&mut self, ask: Ask, order: Order, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_naming(cx);
        let handle = || cx.focus_handle().tab_stop(true);
        let question = Question { ask, order, no: handle(), both: handle(), yes: handle() };
        let focus = match ask {
            Ask::Trash | Ask::Shift | Ask::Drop => &question.yes,
            Ask::Forever => &question.no,
            Ask::Taken => &question.both,
        };
        window.focus(focus, cx);
        self.manage.question = Some(question);
        cx.emit(Restaged);
    }

    fn answer(&mut self, clash: Clash, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Question { ask, order, .. }) = self.manage.question.take() else { return };
        cx.emit(Restaged);
        window.focus(&self.focus, cx);
        let order = match (ask, order) {
            (Ask::Forever, Order::Discard { path }) => Order::Erase { path },
            (Ask::Taken, order) => order.settling(clash),
            (_, order) => order,
        };
        self.start(order, window, cx);
    }

    pub fn withdraw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let asked = self.unask(cx);
        if asked {
            window.focus(&self.rest(cx), cx);
        }
        asked
    }

    pub(super) fn unask(&mut self, cx: &mut Context<Self>) -> bool {
        let asked = self.manage.question.take().is_some();
        if asked {
            cx.emit(Restaged);
        }
        asked
    }

    fn is_taken(&self) -> bool {
        self.manage.question.as_ref().is_some_and(|question| question.ask == Ask::Taken)
    }

    fn turn(&self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Question { ask, no, both, yes, .. }) = &self.manage.question else { return };
        let all = [Some(no), (*ask == Ask::Taken).then_some(both), Some(yes)];
        let all: Vec<_> = all.into_iter().flatten().collect();
        let at = all.iter().position(|focus| focus.is_focused(window));
        let to = at.map_or(0, |at| (at + by) % all.len());
        window.focus(all[to], cx);
    }

    pub fn start(&mut self, order: Order, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone().filter(|_| !self.manage.working) else { return };
        if let Some(path) = order.leaves() {
            let views: Vec<_> = desk::views(cx).cloned().collect();
            if views.iter().any(|files| files.read(cx).is_busy(&root, path)) {
                return act(&self.desk.model, cx, |m| m.fail(live!(explorer.still_saving)));
            }
            for files in views {
                files.update(cx, |files, cx| files.hold(&root, path, cx));
            }
        }
        self.manage.working = true;
        (self.manage.failed, self.missed) = (None, None);
        let (place, asked) = (root.clone(), order.clone());
        let work = cx.background_spawn(async move { place.carry_out(&asked, trash::send) });
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let done = work.await;
            cx.update(|cx| {
                carry(&root, &order, &done, cx);
                let _ = window.update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| this.finish(&root, order, done, window, cx))
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn finish(
        &mut self,
        root: &Root,
        order: Order,
        done: Result<PathBuf, Trouble>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.manage.working = false;
        cx.notify();
        let here = self.root.as_ref() == Some(root);
        let asks = |clash: &Clash| *clash == Clash::Ask && self.shown;
        match (done, &order) {
            (Ok(new), _) if here => self.settle_in(&order, new, window, cx),
            (Ok(_) | Err(Trouble::Cancelled), _) => {}
            (Err(Trouble::Exists), Order::Move { clash, .. } | Order::Copy { clash, .. })
                if here && asks(clash) =>
            {
                self.ask(Ask::Taken, order, window, cx);
            }
            (Err(Trouble::NoTrash), Order::Discard { .. }) if here && self.shown => {
                self.ask(Ask::Forever, order, window, cx);
            }
            (Err(why), _) => {
                let failed = Failed { order, why };
                if here {
                    self.manage.failed = Some(failed);
                    self.reread(cx);
                } else {
                    act(&self.desk.model, cx, |m| m.fail(Live::new(move || failed.text())));
                }
            }
        }
    }

    fn settle_in(
        &mut self,
        order: &Order,
        new: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_naming(cx);
        if let Some(path) = order.leaves() {
            let under = |of: Option<&PathBuf>| of.is_some_and(|of| of.starts_with(path));
            if under(self.manage.within.as_ref()) {
                self.manage.within = None;
            }
            if under(self.manage.held.as_ref().map(|held| &held.path)) {
                self.manage.held = None;
            }
            if under(self.manage.compared.as_ref().map(|(_, path, _)| path)) {
                self.stop_comparing(cx);
            }
            match order.deletes() {
                true => self.tree.leave(path),
                false => self.tree.moved(path, &new),
            }
        }
        window.focus(&self.focus, cx);
        if !order.deletes() {
            self.tree.open(new.parent().unwrap_or(Path::new("")));
            self.aim = Some(new.clone());
        }
        self.search.names = None;
        if self.searching(cx) {
            self.find(window, cx);
        }
        self.reread(cx);
        if let Order::Make { folder: false, .. } = order {
            self.open(new, window, cx);
        }
    }

    fn reread(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.refresh(cx);
    }

    pub(super) fn field(&self, path: &Path) -> Option<Div> {
        let naming = self.manage.naming.as_ref()?;
        let mine = match &naming.what {
            Named::Old(old) => old == path,
            Named::New(..) => false,
        };
        mine.then(|| field(&naming.input))
    }

    pub(super) fn new_field(&self) -> Option<Div> {
        self.manage.naming.as_ref().map(|naming| field(&naming.input))
    }

    pub fn asked(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Question { ask, order, no, both, yes } = self.manage.question.as_ref()?;
        let about = name(order.about());
        let (text, label) = match ask {
            Ask::Trash => (t!(explorer.ask_trash, name = about), t!(explorer.delete)),
            Ask::Forever => (t!(explorer.ask_forever, name = about), t!(explorer.delete_forever)),
            Ask::Shift => (t!(explorer.ask_move, name = about), t!(explorer.go_on)),
            Ask::Drop => (self.dropped_text(order), t!(explorer.move_it)),
            Ask::Taken => (t!(explorer.ask_replace, name = about), t!(explorer.replace)),
        };
        let deletes = matches!(ask, Ask::Trash | Ask::Forever);
        let root = self.root.as_ref()?;
        let lost = match order {
            Order::Move { from, into, .. } | Order::Copy { from, into, .. } => {
                (*ask == Ask::Taken).then(|| into.join(from.file_name().unwrap_or_default()))
            }
            _ => deletes.then(|| order.about().to_owned()),
        };
        let unsaved = lost.is_some_and(|path| {
            desk::views(cx).any(|files| files.read(cx).unsaved_under(root, &path))
        });
        let busy = *ask == Ask::Shift || ((deletes || *ask == Ask::Drop) && self.agent_here(cx));
        let color = match ask {
            Ask::Trash | Ask::Forever => COLOR_SEMANTIC_FAULT,
            Ask::Shift | Ask::Taken => COLOR_SEMANTIC_CHECKPOINT,
            Ask::Drop => COLOR_ACCENT_CERENKOV,
        };
        let line = |text: &'static str| {
            let sign = glyph("alert", 15., COLOR_SEMANTIC_CHECKPOINT);
            muted().flex().items_center().gap_2().child(sign).child(text)
        };
        let choice = |id, label, look, focus: &FocusHandle, run: Reply| -> Stateful<Div> {
            button(id, label, look, true)
                .track_focus(focus)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| run(this, window, cx)),
                )
                .on_action(cx.listener(move |this, _: &Confirm, window, cx| run(this, window, cx)))
        };
        let back = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.withdraw(window, cx);
        };
        Some(
            floating()
                .key_context("Question")
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.turn(1, window, cx)))
                .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                    let last = if this.is_taken() { 2 } else { 1 };
                    this.turn(last, window, cx);
                }))
                .w(px(QUESTION_W))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().child(text))
                .children(busy.then(|| line(t!(explorer.agent_here))))
                .children(unsaved.then(|| line(t!(explorer.loses_unsaved))))
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(choice("no", t!(common.cancel), Look::Ghost, no, back))
                        .when(*ask == Ask::Taken, |d| {
                            d.child(choice(
                                "both",
                                t!(explorer.keep_both),
                                Look::Soft,
                                both,
                                |this, window, cx| this.answer(Clash::Both, window, cx),
                            ))
                        })
                        .child(choice(
                            "yes",
                            label,
                            Look::Solid(color),
                            yes,
                            |this, window, cx| this.answer(Clash::Replace, window, cx),
                        )),
                ),
        )
    }

    pub(super) fn failure(&self, cx: &mut Context<Self>) -> Option<Div> {
        let text = clean(&self.manage.failed.as_ref()?.text(), 2 * NAME_CHARS);
        let close = dismiss("close-failure").on_click(cx.listener(|this, _, _, cx| {
            this.manage.failed = None;
            cx.notify();
        }));
        Some(warning(text).mx_3().mb_2().text_size(SMALL).child(close))
    }

    pub(super) fn scope(&self, cx: &mut Context<Self>) -> Option<Div> {
        let within = self.manage.within.as_ref()?;
        let text = t!(explorer.within, name = clean(&within.to_string_lossy(), NAME_CHARS));
        let close =
            dismiss("close-scope").size(px(22.)).on_click(cx.listener(|this, _, window, cx| {
                this.manage.within = None;
                this.find(window, cx);
            }));
        Some(
            muted()
                .flex_none()
                .px_4()
                .pb_2()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(SMALL)
                .child(glyph("folder", 13., COLOR_TEXT_MUTED))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(close),
        )
    }
}

fn carry(root: &Root, order: &Order, done: &Result<PathBuf, Trouble>, cx: &mut App) {
    desk::on_each(cx, |files, window, cx| {
        if let (Ok(new), true) = (done, order.replaces()) {
            files.forget(root, new, window, cx);
        }
        match (done, order.leaves()) {
            (_, None) => {}
            (Err(_), Some(path)) => files.release(root, path, cx),
            (Ok(_), Some(path)) if order.deletes() => files.forget(root, path, window, cx),
            (Ok(new), Some(path)) => files.moved(root, path, new, cx),
        }
    });
}

fn moves(from: &Path, into: &Path) -> bool {
    from.is_relative() && from.parent() != Some(into) && !into.starts_with(from)
}

type Reply = fn(&mut Explorer, &mut Window, &mut Context<Explorer>);

fn field(input: &Entity<TextInput>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .px_1()
        .rounded(px(RADIUS_BADGE))
        .bg(COLOR_SURFACE_VOID)
        .border_1()
        .border_color(COLOR_ACCENT_CERENKOV)
        .child(input.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_moves_only_to_another_folder() {
        for (from, into, does) in [
            ("a.rs", "src", true),
            ("src/a.rs", "", true),
            ("src/web", "docs", true),
            ("src/a.rs", "src", false),
            ("a.rs", "", false),
            ("src", "src", false),
            ("src", "src/web", false),
            ("/etc/passwd", "src", false),
        ] {
            assert_eq!(moves(Path::new(from), Path::new(into)), does, "{from} → {into}");
        }
    }
}
