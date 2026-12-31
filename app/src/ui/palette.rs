use std::ops::Range;

use gpui::{
    Action, App, Context, Entity, EventEmitter, Focusable, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, div, prelude::*, uniform_list,
};
use stardust_core::{JobId, PermissionMode, ProjectId, SessionId};
use stardust_texts::t;

use super::{
    ChooseSecurity, Confirm, FindFile, FindInTalk, FindText, FixFindings, LargerText, NewProject,
    NewSession, OpenFolderInEditor, OpenInEditor, OpenWindow, ReopenFile, ReplaceText,
    ReviewSession, SelectDown, SelectUp, ShowFiles, ShowGraph, ShowHome, ShowSettings, ShowWork,
    SmallerText, StartProject, StopProject, ToggleChanges, ToggleEvents, TogglePanel,
    ToggleProject, ToggleTerminal, UsualText, act,
    explorer::OpenFolder,
    file_view::{Down, Duplicate, LeaveText, OpenFile, ToggleComment, Up},
    input::{Changed, TextInput},
    modes::{ChooseMode, SwitchMode},
    phases::phase_name,
    shortcuts::shortcut,
    terminals,
    widgets::*,
};
use crate::{
    file_icon,
    files::Root,
    fuzzy,
    model::{Deed, DockTab, Model, NodeKey, Tab, View},
    page::split_lines,
    scale::{Part, keep},
    text::clean,
    theme::*,
};

const ITEM_H: f32 = 36.;
const AROUND: f32 = 260.;

pub struct Picked(pub Option<Box<dyn Action>>);

enum Target {
    Action(Box<dyn Action>),
    Project(ProjectId),
    Session(SessionId),
    Job(JobId),
    Node(NodeKey),
}

struct Item {
    label: String,
    hint: SharedString,
    icon: Option<&'static str>,
    color: gpui::Rgba,
    target: Target,
}

pub struct Palette {
    model: Entity<Model>,
    root: Option<Root>,
    query: Entity<TextInput>,
    items: Vec<Item>,
    known: usize,
    matches: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

pub struct Offer {
    pub text: bool,
    pub file: bool,
    pub folder: bool,
    pub closed: bool,
    pub talk: bool,
    pub fixes: bool,
    pub security: bool,
    pub modes: Vec<(&'static str, String, Option<PermissionMode>)>,
}

impl EventEmitter<Picked> for Palette {}

impl Palette {
    pub fn new(
        model: Entity<Model>,
        root: Option<Root>,
        offer: Offer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(nav.search_hint), 1, cx).bare());
        window.focus(&query.focus_handle(cx), cx);
        cx.subscribe(&query, |this, _, _: &Changed, cx| this.filter(cx)).detach();
        let items = items(model.read(cx), offer, cx);
        let known = items.len();
        let matches = (0..known).collect();
        let scroll = keep(UniformListScrollHandle::new(), Part::Interface, cx);
        Self { model, root, query, items, known, matches, selected: 0, scroll }
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().trim().to_owned();
        self.items.truncate(self.known);
        self.matches = fuzzy::filter(&query, self.items.iter().map(|i| i.label.as_str()));
        if let Some(root) = self.root.clone().filter(|_| !query.is_empty()) {
            let shown = clean(&query, 200);
            let (label, icon, open): (_, _, Box<dyn Action>) = if query.ends_with('/') {
                let open = OpenFolder { root, path: query.as_str().into() };
                (t!(palette.open_folder, path = shown), "folder", Box::new(open))
            } else {
                let (path, lines) = split_lines(&query);
                let icon = file_icon::of(path.as_ref()).unwrap_or("file");
                let open = OpenFile { root, path: path.into(), lines };
                (t!(palette.open_file, path = shown), icon, Box::new(open))
            };
            self.items.push(Item {
                label,
                hint: SharedString::default(),
                icon: Some(icon),
                color: COLOR_TEXT_MUTED,
                target: Target::Action(open),
            });
            let at = if query.contains(['/', '.']) { 0 } else { self.matches.len() };
            self.matches.insert(at, self.known);
        }
        self.select(0, cx);
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            let ix = (self.selected as isize + by).rem_euclid(self.matches.len() as isize);
            self.select(ix as usize, cx);
        }
    }

    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(&item) = self.matches.get(ix) else { return };
        let mut action = None;
        match &self.items[item].target {
            Target::Action(a) => action = Some(a.boxed_clone()),
            Target::Project(id) => act(&self.model, cx, |m| m.show(View::Project(*id))),
            Target::Session(id) => act(&self.model, cx, |m| m.open_session(*id)),
            Target::Job(id) => act(&self.model, cx, |m| m.open_job(*id)),
            Target::Node(key) => act(&self.model, cx, |m| m.open_step(key.clone(), Tab::Talk)),
        }
        cx.emit(Picked(action));
    }
}

fn items(model: &Model, offer: Offer, cx: &App) -> Vec<Item> {
    let action = |icon, label: &str, action: Box<dyn Action>| Item {
        label: label.into(),
        hint: shortcut(&*action, cx),
        icon: Some(icon),
        color: COLOR_TEXT_MUTED,
        target: Target::Action(action),
    };
    let mut items = vec![
        action("plus", t!(nav.new_session), Box::new(NewSession)),
        action("folder", t!(nav.new_project), Box::new(NewProject)),
        action("home", t!(palette.home), Box::new(ShowHome)),
        action("work", t!(palette.work), Box::new(ShowWork)),
        action("files", t!(palette.files), Box::new(ShowFiles)),
        action("search", t!(palette.find_file), Box::new(FindFile)),
        action("search", t!(palette.find_text), Box::new(FindText)),
        action("replace", t!(palette.replace_text), Box::new(ReplaceText)),
        action("window", t!(palette.window), Box::new(OpenWindow)),
        action("settings", t!(nav.settings), Box::new(ShowSettings)),
        action("plus", t!(palette.larger_text), Box::new(LargerText)),
        action("minus", t!(palette.smaller_text), Box::new(SmallerText)),
        action("text", t!(palette.usual_text), Box::new(UsualText)),
        action("activity", t!(palette.events), Box::new(ToggleEvents)),
    ];
    if offer.file {
        items.push(action("code", t!(editor.open_file), Box::new(OpenInEditor)));
    }
    if offer.folder {
        let mut folder = action("folder", t!(editor.open_folder), Box::new(OpenFolderInEditor));
        if !offer.file {
            folder.hint = shortcut(&OpenInEditor, cx);
        }
        items.push(folder);
    }
    if offer.talk {
        items.push(action("search", t!(finding.open), Box::new(FindInTalk)));
    }
    if offer.text {
        items.extend([
            action("edit", t!(palette.comment), Box::new(ToggleComment)),
            action("chevron-up", t!(palette.move_up), Box::new(Up)),
            action("chevron", t!(palette.move_down), Box::new(Down)),
            action("duplicate", t!(palette.duplicate), Box::new(Duplicate)),
            action("back", t!(palette.leave_text), Box::new(LeaveText)),
        ]);
    }
    if offer.closed {
        items.push(action("file", t!(viewer.reopen), Box::new(ReopenFile)));
    }
    if model.active.is_some() {
        items.push(action("graph", t!(palette.graph), Box::new(ShowGraph)));
    }
    if !model.viewing && model.open_one().is_some_and(|(_, open)| open.diff.is_some()) {
        items.push(action("panel", t!(palette.changes), Box::new(ToggleChanges)));
    }
    if let View::Session(session) = model.view {
        if model.starts(session) {
            items.push(action("play", t!(serving.start_it), Box::new(StartProject)));
        }
        if model.stops(session) {
            items.push(action("stop", t!(serving.stop_it), Box::new(StopProject)));
        }
        if model.allows(session, Deed::Review) {
            items.push(action("dome", t!(reviews.ask), Box::new(ReviewSession)));
        }
        if offer.fixes {
            items.push(action("dome", t!(fixes.ask_all), Box::new(FixFindings)));
        }
        if model.dock_tabs().contains(&DockTab::Project) {
            items.push(action("terminal", t!(palette.project_output), Box::new(ToggleProject)));
        }
    }
    if offer.security {
        items.push(action("dome", t!(security.menu), Box::new(ChooseSecurity)));
    }
    if !offer.modes.is_empty() {
        items.push(action("lock", t!(modes.choose), Box::new(ChooseMode)));
    }
    for (icon, label, mode) in offer.modes {
        items.push(action(icon, &label, Box::new(SwitchMode(mode))));
    }
    if model.owner_here().is_some() {
        items.push(action("terminal", t!(palette.terminal), Box::new(ToggleTerminal)));
        items.push(action("plus", t!(terminal.new), Box::new(terminals::New)));
        items.push(action("dock", t!(palette.dock), Box::new(TogglePanel)));
    }
    items.extend(model.projects.iter().map(|p| Item {
        label: p.name.clone(),
        hint: t!(palette.project).into(),
        icon: Some("folder"),
        color: COLOR_ACCENT_CERENKOV,
        target: Target::Project(p.id),
    }));
    items.extend(model.sessions.iter().map(|s| Item {
        label: s.title.clone(),
        hint: t!(palette.session).into(),
        icon: None,
        color: look(model, s).1,
        target: Target::Session(s.id),
    }));
    items.extend(model.jobs.iter().map(|w| Item {
        label: w.spec.name.clone(),
        hint: t!(palette.job).into(),
        icon: None,
        color: job_color(w),
        target: Target::Job(w.id),
    }));
    items.extend(model.jobs.iter().flat_map(|w| {
        w.nodes.iter().map(|n| Item {
            label: format!("{} › {}", w.spec.name, phase_name(n)),
            hint: node_label(n).into(),
            icon: None,
            color: node_color(n),
            target: Target::Node((w.id, n.spec.id.clone())),
        })
    }));
    items
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "items",
            self.matches.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|ix| {
                        let item = &this.items[this.matches[ix]];
                        div()
                            .id(ix)
                            .h(px(ITEM_H))
                            .w_full()
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded(px(RADIUS_PANEL_CONTROL))
                            .cursor_pointer()
                            .when(ix == this.selected, |d| d.bg(veil(0.09)))
                            .when(ix != this.selected, |d| d.hover(|s| s.bg(veil(0.05))))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                            .child(div().w(px(16.)).flex_none().flex().justify_center().child(
                                match item.icon {
                                    Some(name) if name.starts_with("file-") => painted(name, 16.),
                                    Some(name) => glyph(name, 16., item.color).into_any_element(),
                                    None => dot(item.color).into_any_element(),
                                },
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(item.label.clone()))
                            .child(keys(item.hint.clone()))
                    })
                    .collect()
            }),
        );
        let height = (self.matches.len().clamp(1, 10) as f32) * ITEM_H;
        let room = units(window.viewport_size().height) - AROUND;
        let height = height.min(room.max(ITEM_H * 3.));
        floating()
            .key_context("Palette")
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.pick(this.selected, cx)))
            .w(px(620.))
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .h(px(44.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(px(15.))
                    .child(glyph("search", 17., COLOR_TEXT_MUTED))
                    .child(self.query.clone()),
            )
            .child(div().h(px(height)).map(|d| {
                if self.matches.is_empty() {
                    d.child(placeholder(t!(palette.none)))
                } else {
                    d.child(list.track_scroll(&self.scroll).size_full())
                }
            }))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(SMALL)
                    .text_color(COLOR_SYNTAX_COMMENT)
                    .child(t!(palette.help))
                    .children(self.root.as_ref().map(|_| div().child(t!(palette.file_help)))),
            )
    }
}
