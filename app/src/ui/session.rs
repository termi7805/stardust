use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, DragMoveEvent, Entity, Focusable, FollowMode,
    FontWeight, ListAlignment, ListOffset, ListState, Pixels, Rgba, Stateful, Task, Window,
    actions, deferred, div, image_cache, list, prelude::*, px, retain_all,
};
use stardust_core::{
    DeliveryKind, DeliveryState, Engine, Entry, Failure, Notice, Problem, Session, SessionId,
    SessionStatus, ToolCall, ToolKind, ToolStep, Turn, Worktree, WorktreeError, WorktreeId,
};
use stardust_texts::t;

use super::{
    NewSession, ShowFiles, accounts, act,
    commands::{self, Asked, CommandMenu, Own},
    diff_list::{self, DiffList, Owner},
    engine::{self, EngineEvent, EnginePicker},
    file_view::{FileView, Touched},
    inline::{paint, parse},
    input::{Copy, Hint, TextInput},
    select::{Piece, Pieces, Selection, copied, surface},
    shell::center_width,
    tray::{self, Tray, drops},
    watch,
    widgets::*,
};
use crate::{
    attach::{Files, Message},
    files::Root,
    model::{Changes, Inside, Model, Open, Shown, github_url},
    settings::Settings,
    text::{self, LINE_CHARS, Live, clean, live, told},
    theme::*,
};

actions!(session, [Send]);

const SIDE_W: f32 = 520.;
const SIDE_MIN: f32 = 340.;
const TALK_MIN: f32 = 420.;
const SIDE_GAP: f32 = 12.;
const SAVE_AFTER: Duration = Duration::from_millis(400);
pub const TEXT_W: f32 = 760.;
const ICON_IN: f32 = -7.;

type Place = (SessionId, Vec<String>);

pub struct SessionView {
    model: Entity<Model>,
    list: ListState,
    selection: Entity<Selection>,
    input: Entity<TextInput>,
    commands: Entity<CommandMenu>,
    engine: Entity<EnginePicker>,
    shown: Option<(Place, u64, usize)>,
    left: Vec<Option<(u64, Pixels)>>,
    tray: Entity<Tray>,
    drafts: Vec<(SessionId, Message)>,
    menu: bool,
    changes_hidden: bool,
    diff: Entity<DiffList>,
    files: Entity<FileView>,
    side: Option<f32>,
    saving: Task<()>,
    asking: Option<Ask>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Delete,
    Discard,
}

impl SessionView {
    pub fn new(
        model: Entity<Model>,
        files: Entity<FileView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mask = Changes::SESSIONS | Changes::TALK | Changes::STATUS | Changes::VIEW;
        watch(&model, mask, cx);
        let settings = Settings::load();
        let input =
            cx.new(|cx| TextInput::new(|| t!(session.placeholder), 10, cx).bare().with_files());
        let tray = cx.new(|cx| Tray::new(model.clone(), &input, cx));
        cx.observe(&tray, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&files, |_, _, _: &Touched, cx| cx.notify()).detach();
        cx.subscribe_in(&model, window, |this, model, changes, window, cx| {
            if changes.intersects(Changes::TALK) {
                this.sync(&model.clone(), window, cx);
            }
            if changes.intersects(Changes::TALK | Changes::SESSIONS) {
                this.follow(cx);
            }
        })
        .detach();
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let selection = cx.new(|cx| Selection::new(list.clone(), cx));
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        let commands = cx.new(|cx| CommandMenu::new(model.clone(), input.clone(), &Own::ALL, cx));
        cx.subscribe_in(&commands, window, |this, _, asked: &Asked, window, cx| {
            this.run(asked.0, &asked.1, window, cx);
        })
        .detach();
        let engine = cx.new(|cx| EnginePicker::new(model.clone(), Engine::default(), cx));
        cx.subscribe_in(&engine, window, |this, picker, event, window, cx| match event {
            EngineEvent::Opened => {
                this.menu = false;
                cx.notify();
            }
            EngineEvent::Chosen => {
                let engine = picker.read(cx).engine();
                let Some((session, _)) = this.model.read(cx).open_one() else { return };
                let id = session.id;
                act(&this.model, cx, |m| m.set_engine(id, engine));
            }
            EngineEvent::Closed => this.focus_input(window, cx),
        })
        .detach();
        Self {
            diff: cx.new(|cx| DiffList::new(model.clone(), cx)),
            model,
            list,
            selection,
            input,
            commands,
            engine,
            shown: None,
            left: vec![],
            tray,
            drafts: vec![],
            menu: false,
            changes_hidden: settings.changes_hidden,
            files,
            side: settings.side_width,
            saving: Task::ready(()),
            asking: None,
        }
    }

    pub fn attach(&self, path: PathBuf, cx: &mut Context<Self>) -> bool {
        self.tray.update(cx, |tray, cx| tray.add(vec![path], cx))
    }

    pub fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let shown = model.open_one().is_some_and(|(_, open)| open.diff.is_some());
        if model.viewing || !shown {
            return;
        }
        self.changes_hidden = match model.file_beside() {
            Some(_) => false,
            None => !self.changes_hidden,
        };
        act(&self.model, cx, Model::close_beside);
        self.remember(cx);
        cx.notify();
    }

    fn remember(&self, cx: &mut Context<Self>) {
        let (changes_hidden, side_width) = (self.changes_hidden, self.side);
        let settings = Settings { changes_hidden, side_width, ..Settings::load() };
        if let Err(e) = settings.save() {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
    }

    fn resize(&mut self, width: Option<f32>, window: &Window, cx: &mut Context<Self>) {
        self.side = width.map(|width| fitted(width, center_width(window)));
        self.saving = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| this.remember(cx));
        });
        cx.notify();
    }

    fn side_width(&self, window: &Window) -> f32 {
        let center = center_width(window);
        let usual = (center * 0.46).min(SIDE_W);
        self.side.filter(|_| roomy(center)).map_or(usual, |width| fitted(width, center))
    }

    pub fn room_beside(&self, window: &Window) -> Option<f32> {
        roomy(center_width(window)).then(|| self.side_width(window))
    }

    fn file(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        self.model.read(cx).file_beside()?;
        let alone = center_width(window) - 2. * SIDE_GAP;
        let width = self.room_beside(window).unwrap_or(alone);
        self.files.update(cx, |files, cx| files.fill(width, cx));
        let fill = gpui::StyleRefinement::default().size_full();
        Some(side(width).text_size(TEXT).line_height(LINE).child(self.files.clone().cached(fill)))
    }

    fn handle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("resize")
            .absolute()
            .left(px(-6.))
            .top_0()
            .w(px(10.))
            .h_full()
            .flex()
            .justify_center()
            .group("resize")
            .occlude()
            .cursor_col_resize()
            .aria_label(t!(session.resize))
            .on_drag(Resizing, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                if ev.click_count() == 2 {
                    this.resize(None, window, cx);
                }
            }))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .group_hover("resize", |s| s.bg(fade(COLOR_ACCENT_CERENKOV, 0.6))),
            )
    }

    fn follow(&self, cx: &mut Context<Self>) {
        if let Some((session, _)) = self.model.read(cx).open_one() {
            let session = session.clone();
            self.engine.update(cx, |picker, cx| picker.follow(&session, cx));
        }
    }

    fn run(&mut self, own: Own, rest: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, _)) = self.model.read(cx).open_one() else { return };
        let session = session.clone();
        let mut left = rest.to_owned();
        match own {
            Own::Model | Own::Effort => {
                self.engine.update(cx, |picker, cx| picker.show(window, cx));
            }
            Own::Rename if rest.is_empty() => left = format!("{} {}", own.name(), session.title),
            Own::Rename => {
                if !act(&self.model, cx, |m| m.rename_session(session.id, rest.into())) {
                    return;
                }
                left.clear();
            }
            Own::Clear => {
                let worktree = self.model.read(cx).worktree(session.worktree);
                if let Some(Err(e)) = worktree.map(Worktree::can_enter) {
                    return act(&self.model, cx, |m| {
                        m.fail(Failure::from(Problem::from(e)).into())
                    });
                }
                self.start_again(&session, window, cx);
            }
        }
        self.input.update(cx, |input, cx| input.set_text(left, cx));
    }

    fn start_again(&self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        let place = (session.worktree, Some(session.engine.clone()));
        act(&self.model, cx, |m| m.place = Some(place));
        window.dispatch_action(Box::new(NewSession), cx);
    }

    fn sync(&mut self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<Self>) {
        let read = model.read(cx);
        let Some(open) = &read.open else { return };
        let id = open.id;
        let place = (id, open.inside.iter().map(|inside| inside.id.clone()).collect::<Vec<_>>());
        let now = open.talk().map_or((0, 0), |c| (c.forgotten, c.entries.len()));
        let old = self.shown.replace((place.clone(), now.0, now.1));
        let moved = old.as_ref().is_none_or(|(old, ..)| *old != place);
        match &old {
            Some((_, forgotten, len)) if !moved && now.1 > 0 && *len > 0 => {
                let (forgotten, len) = (*forgotten, *len);
                let gone = ((now.0 - forgotten.min(now.0)) as usize).min(len);
                self.list.splice(0..gone, 0);
                let left = len - gone;
                self.list.splice(left..left, now.1.saturating_sub(left));
                self.list.remeasure_items(left.saturating_sub(1)..now.1);
            }
            _ => {
                let left = self.leave(old.as_ref().filter(|_| moved), &place);
                self.list.reset(now.1);
                self.list.set_follow_mode(FollowMode::Tail);
                if let Some((entry, offset_in_item)) = left {
                    let item_ix = entry.saturating_sub(now.0) as usize;
                    self.list.scroll_to(ListOffset { item_ix, offset_in_item });
                }
            }
        }
        if moved {
            self.selection.update(cx, |selection, cx| selection.clear(cx));
            self.focus_talk(window, cx);
        }
        if old.as_ref().is_none_or(|((shown, _), ..)| *shown != id) {
            if let Some(((old, _), ..)) = old {
                let text = self.input.read(cx).text().to_owned();
                let files = self.tray.update(cx, |tray, cx| tray.set(Files::default(), cx));
                self.drafts.retain(|(id, _)| *id != old);
                self.drafts.push((old, Message { text, files }));
            }
            let draft = self.drafts.iter().position(|(d, _)| *d == id);
            let draft = draft.map(|ix| self.drafts.remove(ix).1).unwrap_or_default();
            self.input.update(cx, |input, cx| input.set_text(draft.text, cx));
            self.tray.update(cx, |tray, cx| tray.set(draft.files, cx));
            (self.menu, self.asking) = (false, None);
        }
        let (unsent, arrived) = model.update(cx, |m, _| {
            let mine = |all: &mut Vec<(SessionId, Message)>| {
                all.extract_if(.., |(s, _)| *s == id)
                    .map(|(_, message)| message)
                    .collect::<Vec<_>>()
            };
            (mine(&mut m.unsent), mine(&mut m.arrived))
        });
        if unsent.is_empty() && arrived.is_empty() {
            return;
        }
        let text = self.input.read(cx).text().to_owned();
        let mut now = Message { text, files: self.tray.read(cx).files().clone() };
        if arrived.contains(&now) {
            now = Message::default();
        }
        let (mut texts, mut files) = (vec![], Files::default());
        for message in unsent.into_iter().chain([now]) {
            texts.push(message.text);
            files.join(message.files);
        }
        texts.retain(|text| !text.is_empty());
        self.input.update(cx, |input, cx| input.set_text(texts.join("\n\n"), cx));
        self.tray.update(cx, |tray, cx| tray.set(files, cx));
    }

    fn leave(&mut self, old: Option<&(Place, u64, usize)>, now: &Place) -> Option<(u64, Pixels)> {
        let ((session, inside), forgotten, _) = old?;
        if *session != now.0 {
            self.left.clear();
            return None;
        }
        if inside.len() < now.1.len() {
            let top = self.list.logical_scroll_top();
            let here = (forgotten + top.item_ix as u64, top.offset_in_item);
            self.left.resize(inside.len(), None);
            self.left.push((!self.list.is_following_tail()).then_some(here));
            return None;
        }
        let left = self.left.get(now.1.len()).copied().flatten();
        self.left.truncate(now.1.len());
        left
    }

    fn focus_talk(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.inside(cx) {
            return self.focus_input(window, cx);
        }
        let focus = self.selection.read(cx).focus().clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn inside(&self, cx: &App) -> bool {
        self.model.read(cx).open.as_ref().is_some_and(|open| !open.inside.is_empty())
    }

    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn copy_selection(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let (session, open) = model.open_one().unzip();
        let conversation = open.and_then(Open::talk);
        let worktree = session.and_then(|session| model.worktree(session.worktree));
        let root = worktree.map(|worktree| worktree.path.as_path());
        let range = self.selection.read(cx).range();
        let (Some(conversation), Some(range)) = (conversation, range) else {
            return cx.propagate();
        };
        let entries = (conversation.forgotten..)
            .zip(&conversation.entries)
            .skip_while(|(ix, _)| *ix < range.start.entry)
            .take_while(|(ix, _)| *ix <= range.end.entry)
            .map(|(ix, entry)| (ix, pieces(entry, root)));
        let text = copied(&range, entries);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        if let Some((own, rest)) = Own::typed(&text) {
            return self.run(own, rest, window, cx);
        }
        let model = self.model.read(cx);
        let Some((session, _)) = model.open_one() else { return };
        let files = self.tray.read(cx).files().clone();
        if (text.is_empty() && files.is_empty()) || !can_write(model, session) {
            return;
        }
        let id = session.id;
        if act(&self.model, cx, |m| m.say(id, Message { text, files })) {
            self.tray.update(cx, |tray, cx| tray.set(Files::default(), cx));
            self.input.update(cx, |input, cx| input.set_text("", cx));
            self.list.scroll_to_end();
        }
    }

    fn header(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let worktree = model.worktree(session.worktree);
        let (label, color) = session_look(session);
        let others = model
            .sessions
            .iter()
            .filter(|s| s.worktree == session.worktree && s.id != session.id && !s.archived)
            .count();
        let shared = match others {
            0 => None,
            n => Some(t!(session.shared, n = n)),
        };
        let git = worktree.map(|worktree| {
            let name = worktree.repo.file_name().unwrap_or_default().to_string_lossy();
            let text = |text: String| muted().flex_none().max_w(px(200.)).truncate().child(text);
            muted()
                .min_w_0()
                .flex()
                .items_center()
                .gap_3()
                .text_size(SMALL)
                .child(text(name.into_owned()))
                .child(self.copy(
                    ("branch", "branch"),
                    match worktree.in_place {
                        true => worktree.branch.clone(),
                        false => format!("{} → {}", worktree.branch, worktree.base_branch),
                    },
                    worktree.branch.clone(),
                    || t!(session.branch_copied),
                ))
                .child(self.copy(
                    ("worktree", "folder"),
                    short_path(&worktree.path),
                    worktree.path.display().to_string(),
                    || t!(session.path_copied),
                ))
                .children(shared.map(text))
        });
        let compared = model.open_one().is_some_and(|(_, open)| open.diff.is_some());
        let changes = worktree.filter(|_| compared).map(|worktree| {
            let hidden = self.changes_hidden || model.file_beside().is_some();
            let (label, count) = match hidden {
                true => (t!(changes.show), files(worktree.diff)),
                false => (t!(changes.hide), None),
            };
            button("changes", "", Look::Ghost, true)
                .aria_label(label)
                .px_2()
                .child(glyph("panel", 16., COLOR_TEXT_MUTED))
                .children(count)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_changes(cx)))
        });
        let more = icon_button("more", "more", t!(session.more), Look::Ghost, true)
            .when(self.menu, |b| b.bg(veil(0.11)))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu = !this.menu;
                cx.notify();
            }));
        let menu = self.menu.then(|| {
            div().absolute().top(px(36.)).right_0().child(deferred(self.options(session, cx)))
        });
        div()
            .h(px(62.))
            .flex_none()
            .pl_5()
            .pr_3()
            .flex()
            .items_center()
            .gap_3()
            .text_size(TEXT)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_size(TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(session.title.clone()),
                    )
                    .children(git),
            )
            .child(badge(label, color).text_size(SMALL))
            .children(changes)
            .child(
                icon_button("files", "files", t!(nav.files), Look::Ghost, true)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowFiles), cx)),
            )
            .child(div().relative().flex_none().child(more).children(menu))
    }

    fn copy(
        &self,
        (id, icon): (&'static str, &'static str),
        text: String,
        full: String,
        done: Hint,
    ) -> Stateful<Div> {
        let model = self.model.clone();
        div()
            .id(id)
            .tab_index(0)
            .aria_label(done())
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_BADGE))
            .cursor_pointer()
            .hover(|s| s.text_color(COLOR_TEXT_PRIMARY))
            .focus_visible(|s| s.text_color(COLOR_TEXT_PRIMARY))
            .child(glyph(icon, 13., COLOR_TEXT_MUTED))
            .child(div().min_w_0().truncate().child(text))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                act(&model, cx, |m| m.inform(Live::new(move || done().to_owned())));
            })
    }

    fn options(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let (online, idle) = (model.online(), session.status.waiting());
        let (id, place, archived) = (session.id, session.worktree, session.archived);
        let worktree = model.worktree(place);
        let free = worktree.is_some_and(|w| w.clone().retire().is_ok());
        let enter = worktree.is_some_and(|w| w.can_enter().is_ok());
        let ready = worktree.is_some_and(|w| w.ready);
        let in_place = worktree.is_some_and(|w| w.in_place);
        let discards = worktree.is_some_and(|w| w.ready || w.keeps_work());
        type Run =
            fn(&mut SessionView, SessionId, WorktreeId, &mut Window, &mut Context<SessionView>);
        let option = |id_, icon, label: &'static str, enabled: bool, run: Run| {
            let color = if enabled { COLOR_TEXT_MUTED } else { COLOR_SYNTAX_COMMENT };
            row(id_, false)
                .aria_label(label)
                .child(glyph(icon, 15., color))
                .child(div().flex_1().child(label))
                .when(!enabled, |d| d.opacity(0.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.menu = false;
                        run(this, id, place, window, cx);
                        cx.notify();
                    }
                }))
        };
        let line = || div().my_1().h(px(1.)).bg(COLOR_BORDER_SUBTLE);
        floating()
            .w(px(320.))
            .p_1p5()
            .occlude()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_NODE_CARD))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(option(
                "same-worktree",
                "plus",
                match in_place {
                    true => t!(session.same_folder),
                    false => t!(session.same_worktree),
                },
                online && enter,
                |this, id, _, window, cx| {
                    if let Some(session) = this.model.read(cx).session(id).cloned() {
                        this.start_again(&session, window, cx);
                    }
                },
            ))
            .child(line())
            .child(match archived {
                true => option(
                    "archive",
                    "archive",
                    t!(session.unarchive),
                    online,
                    |this, id, _, _, cx| act(&this.model, cx, |m| m.archive_session(id, false)),
                ),
                false => option(
                    "archive",
                    "archive",
                    t!(session.archive),
                    online && idle,
                    |this, id, _, _, cx| act(&this.model, cx, |m| m.archive_session(id, true)),
                ),
            })
            .when(!in_place, |d| {
                d.child(option(
                    "retire",
                    "folder",
                    t!(session.retire),
                    online && free && ready,
                    |this, _, place, _, cx| act(&this.model, cx, |m| m.retire_worktree(place)),
                ))
            })
            .child(line())
            .when(!in_place, |d| {
                d.child(option(
                    "discard",
                    "alert",
                    t!(session.discard),
                    online && free && discards,
                    |this, _, _, _, _| this.asking = Some(Ask::Discard),
                ))
            })
            .child(option(
                "delete",
                "trash",
                t!(session.delete),
                online && idle,
                |this, _, _, _, _| this.asking = Some(Ask::Delete),
            ))
    }

    fn confirmation(&self, session: &Session, cx: &mut Context<Self>) -> Option<Div> {
        let asking = self.asking?;
        let worktree = self.model.read(cx).worktree(session.worktree);
        let branch = worktree.map(|w| w.branch.as_str()).unwrap_or_default();
        let keeps = worktree.is_some_and(Worktree::keeps_work);
        let (text, action) = match asking {
            Ask::Delete if keeps => {
                (t!(session.delete_keeps, branch = branch), t!(session.delete_confirm))
            }
            Ask::Delete => (t!(session.delete_warning).into(), t!(session.delete_confirm)),
            Ask::Discard => {
                (t!(worktree.discard_warning, branch = branch), t!(worktree.discard_confirm))
            }
        };
        let (id, place) = (session.id, session.worktree);
        Some(
            warning(text)
                .mx_3()
                .mb_2()
                .child(button("keep", t!(common.keep), Look::Soft, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.asking = None;
                        cx.notify();
                    },
                )))
                .child(
                    button("confirm", action, Look::Solid(COLOR_SEMANTIC_FAULT), true).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.asking = None;
                            act(&this.model, cx, |m| match asking {
                                Ask::Delete => m.delete_session(id),
                                Ask::Discard => m.discard_worktree(place),
                            });
                            cx.notify();
                        }),
                    ),
                ),
        )
    }

    fn changes(
        &self,
        session: SessionId,
        worktree: Option<&Worktree>,
        shown: Option<&Shown>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.changes_hidden {
            return None;
        }
        let ((commit, diff, truncated), worktree) = (shown?, worktree?);
        let title = files(worktree.diff).unwrap_or_default();
        let blocked = worktree.clone().deliver(commit).err();
        let ready = blocked.is_none() && !truncated && self.model.read(cx).online();
        let why = blocked.filter(|e| {
            matches!(e, WorktreeError::Busy | WorktreeError::Unsaved | WorktreeError::NoFolder)
        });
        let sent = worktree.delivery().filter(|d| d.kind == DeliveryKind::PullRequest);
        let merged = sent.is_some_and(|d| d.state == DeliveryState::Merged);
        let request = sent.map(|d| {
            let (label, url) = match d.state {
                DeliveryState::Merged => (t!(session.pull_request_merged), d.result.clone()),
                _ => (t!(session.see_pull_request), d.result.clone()),
            };
            let icon = glyph("link", 14., COLOR_TEXT_PRIMARY);
            button("see-pr", "", Look::Soft, true)
                .aria_label(label)
                .child(icon)
                .child(label)
                .on_click(move |_, _, cx| {
                    if github_url(&url) {
                        cx.open_url(&url)
                    }
                })
        });
        let deliver = |id, label, look, delivery| {
            button(id, label, look, ready).on_click(cx.listener(
                move |this, ev: &gpui::ClickEvent, _, cx| {
                    if ready && ev.click_count() == 1 {
                        act(&this.model, cx, |m| m.deliver(delivery));
                    }
                },
            ))
        };
        let merge = t!(session.merge, branch = worktree.base_branch);
        let actions = div()
            .flex_none()
            .p_3()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .children(why.map(|e| {
                let text = e.to_string();
                let mut chars = text.chars();
                let first = chars.next().into_iter().flat_map(char::to_uppercase);
                let text = first.chain(chars).chain(['.']).collect::<String>();
                muted().w_full().text_size(SMALL).child(text)
            }))
            .children(request)
            .when(sent.is_none(), |d| {
                let label = t!(session.open_pull_request).into();
                d.child(deliver("pr", label, Look::Soft, DeliveryKind::PullRequest))
            })
            .when(!merged, |d| {
                let look = Look::Solid(COLOR_SEMANTIC_VERIFIED);
                d.child(deliver("merge", merge, look, DeliveryKind::Merge))
            });
        let warnings = diff.borrow().warnings.clone();
        let width = self.side_width(window);
        let root = Root::new(&worktree.path);
        let unsaved = self.files.read(cx).unsaved_in(&root);
        let open = Some(self.files.read(cx).open_in(&root)).filter(|n| *n > 0).map(|n| {
            let button = button("to-files", t!(session.open_files, n = n), Look::Soft, true);
            button.when(unsaved, |d| d.child(dot(COLOR_SEMANTIC_CHECKPOINT))).gap_2().on_click(
                cx.listener(|this, _, window, cx| {
                    act(&this.model, cx, Model::open_beside);
                    this.files.update(cx, |files, cx| files.focus(window, cx));
                }),
            )
        });
        let shown = diff_list::Shown {
            owner: Owner::Session(session),
            text: diff.clone(),
            truncated: *truncated,
            root: Some(root),
        };
        self.diff.update(cx, |list, _| list.show(shown, width, window));
        let warn = |text: String| {
            div().px_4().pb_2().text_color(COLOR_SEMANTIC_FAULT).child(text).flex_none()
        };
        Some(
            side(width)
                .text_size(TEXT)
                .child(
                    div()
                        .h(px(44.))
                        .flex_none()
                        .px_4()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(t!(changes.title)))
                        .child(muted().flex_1().min_w_0().truncate().child(title))
                        .children(open),
                )
                .children(
                    warnings.into_iter().take(4).map(|(file, w)| warn(format!("{file}: {}", w()))),
                )
                .when(*truncated, |d| d.child(warn(t!(changes.too_many).into())))
                .child(div().flex_1().min_h_0().child(self.diff.clone()))
                .child(actions),
        )
    }

    fn above(&self, inside: &Inside, ended: Option<bool>, deep: bool) -> Div {
        let (icon, color) = subagent_look(ended);
        let label = if deep { t!(subagent.back_inside) } else { t!(subagent.back) };
        let model = self.model.clone();
        let bar = div()
            .w_full()
            .max_w(px(TEXT_W))
            .h(px(40.))
            .pl_1()
            .pr_3p5()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(RADIUS_NODE_CARD))
            .bg(COLOR_SURFACE_PANEL)
            .text_size(TEXT)
            .child(icon_button("leave-subagent", "back", label, Look::Ghost, true).on_click(
                move |_, _, cx| {
                    act(&model, cx, Model::leave_subagent);
                },
            ))
            .child(glyph(icon, 15., color))
            .child(div().flex_none().child(t!(tool.subagent)))
            .child(
                muted()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(inside.detail.clone()),
            )
            .when(ended.is_none(), |d| d.child(working()))
            .child(keys("Esc"));
        div().flex_none().w_full().flex().justify_center().px_6().pt_1().pb_2().child(bar)
    }

    fn composer(
        &self,
        session: &Session,
        talk: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let model = self.model.read(cx);
        let (online, ready) = (model.online(), can_write(model, session));
        let id = session.id;
        let action = if session.status == SessionStatus::Working {
            icon_button("stop", "stop", t!(session.stop), Look::Soft, online).on_click(cx.listener(
                move |this, _, window, cx| {
                    act(&this.model, cx, |m| m.interrupt(id));
                    this.focus_input(window, cx);
                },
            ))
        } else {
            icon_button("send", "send", t!(session.send), Look::Solid(COLOR_ACCENT_CERENKOV), ready)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus_input(window, cx);
                    this.send(window, cx);
                }))
        };
        let attached = !self.tray.read(cx).files().is_empty();
        let engine = self.engine.clone();
        let controls = 30. * 2. + 60. + self.engine.read(cx).width(window, cx);
        let room = (talk - 48.).min(TEXT_W) - controls;
        let text = self.input.read(cx).text();
        let composer = if attached || text.contains('\n') || text_width(text, window) > room {
            let side = div().flex_1().min_w_0().flex().justify_end().child(engine);
            composer((self.input.clone(), &self.tray), side.into_any_element(), action, cx)
        } else {
            let write = div().flex_1().min_w_0().child(self.input.clone());
            let add = Tray::button(&self.tray).ml(px(ICON_IN));
            let engine = div().min_w_0().child(engine);
            bar(composing()
                .py_2()
                .items_center()
                .gap_2()
                .child(add)
                .child(write)
                .child(engine)
                .child(action))
        };
        let composer =
            composer.on_action(cx.listener(|this, _: &Send, window, cx| this.send(window, cx)));
        let worktree = self.model.read(cx).worktree(session.worktree);
        let repo = worktree.map(|w| w.repo.clone()).unwrap_or_default();
        commands::attach(&self.commands, (session.engine.backend, &repo), composer, window, cx)
    }
}

struct Resizing;

fn roomy(center: f32) -> bool {
    center >= SIDE_MIN + TALK_MIN + SIDE_GAP
}

fn fitted(width: f32, center: f32) -> f32 {
    width.min(center - TALK_MIN - SIDE_GAP).max(SIDE_MIN)
}

fn side(width: f32) -> Div {
    card().relative().w(px(width)).flex_none().mr(px(SIDE_GAP)).mb_3().flex().flex_col()
}

fn can_write(model: &Model, session: &Session) -> bool {
    let enter = model.worktree(session.worktree).is_some_and(|w| w.can_enter().is_ok());
    model.online() && session.status.waiting() && enter
}

fn turn_end(turn: &Turn, copy: Option<Stateful<Div>>) -> Option<Div> {
    let end = turn.ended.as_ref()?;
    let (icon, label, color) = match end.status {
        SessionStatus::Stopped => ("stop", t!(turn.stopped), COLOR_SYNTAX_COMMENT),
        SessionStatus::Failed => ("alert", t!(turn.failed), COLOR_SEMANTIC_FAULT),
        SessionStatus::Limit => ("alert", t!(turn.limit), COLOR_SEMANTIC_CHECKPOINT),
        SessionStatus::Done | SessionStatus::Working => {
            ("check", t!(turn.done), COLOR_SEMANTIC_VERIFIED)
        }
    };
    let took = text::duration(end.at.saturating_sub(turn.started_at));
    let line = muted()
        .w_full()
        .max_w(px(TEXT_W))
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(SMALL)
        .child(glyph(icon, 13., color))
        .child(format!("{label} · {took}"))
        .children(copy);
    Some(div().w_full().flex().justify_center().px_6().pt_1().pb_4().child(line))
}

fn copy_reply(model: &Entity<Model>, session: SessionId, first: u64) -> Stateful<Div> {
    let model = model.clone();
    div()
        .id(("copy-reply", first))
        .tab_index(0)
        .aria_label(t!(turn.copy_reply))
        .ml_2()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(RADIUS_BADGE))
        .cursor_pointer()
        .hover(|s| s.text_color(COLOR_TEXT_PRIMARY))
        .focus_visible(|s| s.text_color(COLOR_TEXT_PRIMARY))
        .child(glyph("copy", 13., COLOR_TEXT_MUTED))
        .child(t!(turn.copy_reply))
        .on_click(move |_, _, cx| {
            let open = model.read(cx).open.as_ref().filter(|open| open.id == session);
            let conversation = open.and_then(Open::talk);
            let Some(reply) = conversation.and_then(|c| c.reply(first)) else { return };
            cx.write_to_clipboard(ClipboardItem::new_string(reply));
            act(&model, cx, |m| m.inform(Live::new(|| t!(turn.reply_copied).to_owned())));
        })
}

fn composing() -> Div {
    card()
        .w_full()
        .max_w(px(TEXT_W))
        .pl_4()
        .pr_2()
        .flex()
        .rounded(px(RADIUS_MATRIX_CARD))
        .border_color(COLOR_BORDER_STRONG)
        .shadow_md()
}

pub fn composer(
    (input, tray): (Entity<TextInput>, &Entity<Tray>),
    under: AnyElement,
    action: impl IntoElement,
    cx: &App,
) -> Div {
    let add = Tray::button(tray).ml(px(ICON_IN));
    let foot = div().flex().items_center().gap_2().child(add).child(under).child(action);
    let attached = !tray.read(cx).files().is_empty();
    let body = composing().pt_3p5().pb_2().flex_col().gap_2();
    bar(body.when(attached, |d| d.child(tray.clone())).child(input).child(foot))
}

fn bar(body: Div) -> Div {
    div().flex_none().w_full().flex().justify_center().px_6().pb_4().pt_2().child(body)
}

fn pieces(entry: &Entry, root: Option<&Path>) -> Vec<Piece> {
    match entry {
        Entry::Person { text, .. } => {
            vec![Piece { lead: String::new(), text: text.clone(), gap: false }]
        }
        Entry::Agent { text } => blocks(text).into_iter().map(|block| block.piece(root)).collect(),
        Entry::Step(_) | Entry::Note { .. } | Entry::Problem { .. } => vec![],
    }
}

fn entry(
    model: &Entity<Model>,
    entry: &Entry,
    follows_step: bool,
    precedes_step: bool,
    pieces: &mut Pieces,
    root: Option<&Path>,
) -> AnyElement {
    let body = div().w_full().max_w(px(TEXT_W)).flex().flex_col().gap_2();
    let body = match entry {
        Entry::Person { text, files } => body
            .items_end()
            .when(!files.is_empty(), |d| d.child(tray::sent(files, pieces.entry())))
            .when(!text.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(600.))
                        .px_4()
                        .py_2p5()
                        .rounded(px(RADIUS_MATRIX_CARD))
                        .bg(COLOR_SURFACE_ELEVATED)
                        .child(pieces.add(text.clone(), vec![])),
                )
            }),
        Entry::Agent { text } => body.children(markdown(text, pieces, root)),
        Entry::Step(ToolStep { id, call }) => {
            let ToolCall { kind, tool, detail, .. } = call;
            let failed = call.failed();
            let subagent = *kind == ToolKind::Subagent;
            let (name, color) = match failed {
                ended if subagent => subagent_look(ended),
                None => (tool_icon(*kind), COLOR_ACCENT_CERENKOV),
                Some(false) => (tool_icon(*kind), COLOR_SYNTAX_COMMENT),
                Some(true) => ("alert", COLOR_SEMANTIC_FAULT),
            };
            let round = px(RADIUS_NODE_CARD);
            let (model, id) = (model.clone(), id.clone());
            body.child(
                div()
                    .id(("step", pieces.entry()))
                    .when(subagent, |d| {
                        d.tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .focus_visible(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .on_click(move |_, _, cx| act(&model, cx, |m| m.go_inside(id.clone())))
                    })
                    .px_3p5()
                    .py_1()
                    .when(!follows_step, |d| d.pt_2p5().rounded_t(round))
                    .when(!precedes_step, |d| d.pb_2p5().rounded_b(round))
                    .bg(COLOR_SURFACE_PANEL)
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .text_size(TEXT)
                    .child(glyph(name, 15., color))
                    .child(div().flex_none().child(verb(*kind, tool).to_owned()))
                    .child(
                        muted()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono())
                            .text_size(SMALL)
                            .child(detail.clone()),
                    )
                    .when(failed.is_none() && subagent, |d| d.child(working()))
                    .when(subagent, |d| d.child(glyph("chevron-right", 13., COLOR_SYNTAX_COMMENT))),
            )
        }
        Entry::Note { notice } => {
            let text = match notice {
                Notice::Merged { base, .. } => {
                    clean(&t!(session.merged_into, branch = base), LINE_CHARS)
                }
                Notice::PullRequest { url } => {
                    clean(&t!(session.opened_pull_request, url = url), LINE_CHARS)
                }
                other => told(other),
            };
            let url = text.rsplit(' ').next().filter(|url| github_url(url)).map(str::to_owned);
            body.child(match url {
                None => muted().child(text.clone()).into_any_element(),
                Some(url) => button("open-pr", text.clone(), Look::Soft, true)
                    .self_start()
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
            })
        }
        Entry::Problem { failure } => body.child(accounts::failed(failure)),
    };
    let row = div().w_full().flex().justify_center().px_6();
    row.when(!follows_step, |d| d.pt_2())
        .when(!precedes_step, |d| d.pb_2())
        .child(body)
        .into_any_element()
}

fn subagent_look(ended: Option<bool>) -> (&'static str, Rgba) {
    match ended {
        None => ("running", COLOR_ACCENT_CERENKOV),
        Some(false) => ("check", COLOR_SEMANTIC_VERIFIED),
        Some(true) => ("alert", COLOR_SEMANTIC_FAULT),
    }
}

fn working() -> Div {
    div()
        .flex_none()
        .text_size(SMALL)
        .text_color(COLOR_ACCENT_CERENKOV)
        .child(t!(tool.subagent_working))
}

fn verb(kind: ToolKind, tool: &str) -> &str {
    match kind {
        ToolKind::Read => t!(tool.read),
        ToolKind::Edit => t!(tool.edit),
        ToolKind::Write => t!(tool.write),
        ToolKind::Run => t!(tool.run),
        ToolKind::Search => t!(tool.search),
        ToolKind::Fetch => t!(tool.fetch),
        ToolKind::Subagent => t!(tool.subagent),
        ToolKind::Other => tool,
    }
}

fn tool_icon(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "file",
        ToolKind::Edit | ToolKind::Write => "edit",
        ToolKind::Run => "terminal",
        ToolKind::Search => "search",
        ToolKind::Fetch => "globe",
        ToolKind::Subagent | ToolKind::Other => "tool",
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Title,
    Item(usize),
    Text,
    Code,
}

struct Block<'a> {
    kind: Kind,
    label: &'a str,
    text: Cow<'a, str>,
    gap: bool,
}

impl Block<'_> {
    fn piece(self, root: Option<&Path>) -> Piece {
        let lead = match self.kind {
            Kind::Item(depth) => format!("{}- ", " ".repeat(depth)),
            Kind::Title | Kind::Text | Kind::Code => String::new(),
        };
        let text = match self.kind {
            Kind::Code => self.text.into_owned(),
            Kind::Title | Kind::Item(_) | Kind::Text => paint(&parse(&self.text, root)).text,
        };
        Piece { lead, text, gap: self.gap }
    }
}

fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut blocks = vec![];
    let mut code: Option<(&str, String, bool)> = None;
    let mut gap = false;
    let fence = |(label, code, gap): (_, String, bool)| {
        let text = code.trim_end().to_owned().into();
        Block { kind: Kind::Code, label, text, gap }
    };
    for line in text.trim().lines() {
        let start = line.trim_start();
        if start.starts_with("```") {
            match code.take() {
                Some(done) => blocks.push(fence(done)),
                None => {
                    let label = start.trim_start_matches('`');
                    code = Some((label, String::new(), std::mem::take(&mut gap)));
                }
            }
        } else if let Some((_, code, _)) = &mut code {
            code.push_str(line);
            code.push('\n');
        } else if start.is_empty() {
            gap = true;
        } else {
            let title = line.trim_start_matches('#').strip_prefix(' ');
            let title = title.filter(|_| line.starts_with('#'));
            let item = start.strip_prefix("- ").or(start.strip_prefix("* "));
            let (kind, text) = match (title, item) {
                (Some(title), _) => (Kind::Title, title),
                (None, Some(item)) => (Kind::Item(line.len() - start.len()), item),
                (None, None) => (Kind::Text, line),
            };
            let gap = std::mem::take(&mut gap);
            blocks.push(Block { kind, label: "", text: text.into(), gap });
        }
    }
    blocks.extend(code.map(fence));
    blocks
}

fn markdown(text: &str, pieces: &mut Pieces, root: Option<&Path>) -> Vec<Div> {
    let mut paint = |block: Block| {
        if block.kind == Kind::Code {
            return boxed()
                .px_4()
                .rounded(px(RADIUS_NODE_CARD))
                .font_family(mono())
                .text_size(TEXT)
                .line_height(LINE)
                .child(pieces.add(block.text.into_owned(), vec![]).code(block.label));
        }
        let line = paint(&parse(&block.text, root));
        let mut text = pieces.add(line.text, line.styles).icons(line.icons);
        if let Some(root) = root {
            text = text.links(line.links, &Root::new(root));
        }
        match block.kind {
            Kind::Title => {
                div().pt_1().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(text)
            }
            Kind::Item(depth) => {
                let bullet = div().flex_none().text_color(COLOR_SYNTAX_COMMENT).child("•");
                let item = div().flex_1().min_w_0().child(text);
                div().pl(px(4. + depth as f32 * 6.)).flex().gap_2().child(bullet).child(item)
            }
            Kind::Text | Kind::Code => div().child(text),
        }
    };
    blocks(text).into_iter().map(&mut paint).collect()
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let whole = self.model.clone();
        let model = whole.read(cx);
        let Some((session, open)) = model.open_one() else {
            return div().size_full().child(placeholder(t!(session.reading)));
        };
        let session = session.clone();
        let worktree = model.worktree(session.worktree).cloned();
        let diff = open.diff.clone();
        let (talk, id) = (self.model.clone(), session.id);
        let selection = self.selection.clone();
        let root = worktree.as_ref().map(|w| w.path.clone());
        let rows = list(self.list.clone(), move |ix, _: &mut Window, cx: &mut App| {
            let conversation = talk.read(cx).open.as_ref().and_then(Open::talk);
            let entries = conversation.map(|c| &c.entries);
            let get = |ix: usize| entries.and_then(|e| e.get(ix));
            let step = |ix: Option<usize>| matches!(ix.and_then(get), Some(Entry::Step(_)));
            match get(ix) {
                Some(shown) => {
                    let is_step = step(Some(ix));
                    let (before, after) = (step(ix.checked_sub(1)), step(Some(ix + 1)));
                    let end = conversation.and_then(|c| {
                        let turn = c.turn_ending_at(ix)?;
                        let copy =
                            c.said_in(turn).next().map(|_| copy_reply(&talk, id, turn.first));
                        turn_end(turn, copy)
                    });
                    let place = conversation.map_or(0, |c| c.forgotten) + ix as u64;
                    let mut pieces = Pieces::new(selection.clone(), place);
                    let shown = entry(
                        &talk,
                        shown,
                        is_step && before,
                        is_step && after,
                        &mut pieces,
                        root.as_deref(),
                    );
                    div().w_full().child(shown).children(end).into_any_element()
                }
                None => div().into_any_element(),
            }
        });
        let inside = open.inside.last().map(|inside| {
            let ended = open.ended();
            let blank = inside.conversation.as_ref().map(|c| c.entries.is_empty());
            let blank = match blank {
                None => Some(t!(session.reading).to_owned()),
                Some(false) => None,
                Some(true) if !inside.offered => {
                    Some(t!(subagent.not_offered, agent = session.engine.backend.label()))
                }
                Some(true) if ended.is_none() => Some(t!(subagent.silent).to_owned()),
                Some(true) => Some(t!(subagent.not_kept).to_owned()),
            };
            (self.above(inside, ended, open.inside.len() > 1), blank)
        });
        let (above, blank) = inside.unzip();
        let within = above.is_some();
        let rows = surface(&self.selection, rows.size_full(), cx);
        let file = self.file(window, cx);
        let alone = file.is_some() && !roomy(center_width(window));
        let changes = file
            .or_else(|| self.changes(id, worktree.as_ref(), diff.as_ref(), window, cx))
            .map(|side| side.when(roomy(center_width(window)), |d| d.child(self.handle(cx))));
        let taken = changes.as_ref().map_or(0., |_| self.side_width(window) + SIDE_GAP);
        let talk = center_width(window) - taken;
        let composer = (!within).then(|| self.composer(&session, talk, window, cx));
        let rows = match blank.flatten() {
            Some(text) => rows.child(div().absolute().inset_0().child(placeholder(text))),
            None => rows,
        };
        let conversation = if within { div() } else { drops(&self.tray, div()) };
        let conversation = conversation
            .key_context("Talk")
            .on_action(cx.listener(Self::copy_selection))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .children(above)
            .child(rows.flex_1().min_h_0())
            .children(composer);
        let conversation = image_cache(retain_all(("talk", id.0 as u64)))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .child(conversation);
        engine::closing(&self.engine, div(), cx)
            .size_full()
            .when(self.menu, |d| {
                d.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.menu = false;
                        cx.notify();
                    }),
                )
            })
            .flex()
            .flex_col()
            .text_size(TITLE)
            .line_height(px(22.))
            .child(self.header(&session, cx))
            .children(self.confirmation(&session, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<Resizing>, window, cx| {
                        let width = ev.bounds.right() - ev.event.position.x;
                        this.resize(Some(f32::from(width) - SIDE_GAP), window, cx);
                    }))
                    .when(alone, |d| d.pl_3())
                    .when(!alone, |d| d.child(conversation))
                    .children(changes),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_splits_into_the_blocks_it_shows() {
        let text =
            "# Hecho\n\nEl **token** dura `10`\n  - uno\n```rust\nfn a() {}\n\n  b\n```\nfin";
        let shown: Vec<_> = blocks(text).into_iter().map(|b| (b.kind, b.piece(None))).collect();
        let shown: Vec<_> =
            shown.iter().map(|(k, p)| (*k, p.lead.as_str(), p.text.as_str(), p.gap)).collect();
        let expected = [
            (Kind::Title, "", "Hecho", false),
            (Kind::Text, "", "El token dura 10", true),
            (Kind::Item(2), "  - ", "uno", false),
            (Kind::Code, "", "fn a() {}\n\n  b", false),
            (Kind::Text, "", "fin", false),
        ];
        assert_eq!(shown, expected);
    }
}
