use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

use gpui::{
    Action, AnyElement, App, ClickEvent, ClipboardItem, Context, Div, DragMoveEvent, Entity,
    FocusHandle, FontWeight, Pixels, Point, ScrollHandle, SharedString, Stateful, StyleRefinement,
    Subscription, Task, Window, canvas, div, point, prelude::*,
};
use stardust_core::{AttentionKind, DiffStat, Job, JobId, Node, NodeKind, NodeStatus, SessionId};
use stardust_texts::t;

use super::{
    FindInTalk, ShowFiles, ToggleChanges, ToggleProject, act,
    activity::Activity,
    answer::Answers,
    changes::ChangesPanel,
    composer::{Composer, Sent},
    context_menu::{Choice, Closed, ContextMenu},
    conversation::{Conversation, TEXT_W},
    dag::Dag,
    discard::discard_button,
    dock::address,
    engine,
    external::ExternalFoot,
    file_view::findings::{color_of, sign_of, summary_of},
    file_view::{FileView, Touched},
    input::Hint,
    manager::Manager,
    modes::{self, ModePicker, Side},
    pane::{self, Resizing, fitted, roomy, side},
    permits::{Permits, Shows},
    phases::*,
    queue::{Left, QueuePanel},
    reviews::{Reviews, reviews, told},
    setup::SetupPanel,
    shell::center_width,
    shortcuts::shortcut,
    tray::drops,
    watch,
    widgets::*,
    work::delivered,
};
use crate::{
    model::{Changes, Deed, Loss, Model, NodeKey, Tab, View, rejected, runs, step_tabs, stopped},
    scale::{Part, keep},
    settings::Settings,
    talk::Session,
    text::{Live, live},
    theme::*,
};

mod external;
mod watched;

const SAVE_AFTER: Duration = Duration::from_millis(400);
const ONE_LINE: f32 = 900.;
const NARROW: f32 = 640.;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct ShowFindings(pub SessionId);

type Title = (String, Option<AnyElement>, Option<AnyElement>, Vec<AnyElement>);

pub struct RunView {
    model: Entity<Model>,
    answers: Answers,
    conversation: Entity<Conversation>,
    composer: Entity<Composer>,
    queue: Entity<QueuePanel>,
    setup: Entity<SetupPanel>,
    permits: Entity<Permits>,
    mode: Entity<ModePicker>,
    changes: Entity<ChangesPanel>,
    activity: Entity<Activity>,
    dag: Entity<Dag>,
    files: Entity<FileView>,
    manager: Entity<Manager>,
    reviews: Entity<Reviews>,
    foot: Entity<ExternalFoot>,
    removing: Option<u32>,
    menu: Option<(Entity<ContextMenu>, Subscription)>,
    spot: Rc<Cell<Point<Pixels>>>,
    phases: ScrollHandle,
    changes_hidden: bool,
    expanded: bool,
    side: Option<f32>,
    saving: Task<()>,
}

impl RunView {
    pub fn new(
        model: Entity<Model>,
        answers: Answers,
        files: Entity<FileView>,
        manager: Entity<Manager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mask = Changes::SESSIONS | Changes::TALK | Changes::STATUS | Changes::VIEW;
        watch(&model, mask | Changes::JOBS | Changes::CLOCK | Changes::COMMENTS, cx);
        cx.subscribe(&files, |_, _, _: &Touched, cx| cx.notify()).detach();
        cx.subscribe_in(&model, window, |this, _, changes, window, cx| {
            if changes.intersects(Changes::TALK | Changes::VIEW | Changes::JOBS) {
                this.sync(window, cx);
            }
            if changes.intersects(Changes::TALK | Changes::SESSIONS) {
                this.composer.update(cx, |composer, cx| composer.follow(cx));
            }
        })
        .detach();
        let conversation = cx.new(|cx| Conversation::new(model.clone(), cx));
        let composer = cx.new(|cx| Composer::new(model.clone(), window, cx));
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&composer, |this, _, _: &Sent, cx| {
            this.conversation.read(cx).follow_end();
        })
        .detach();
        let queue = cx.new(|cx| QueuePanel::new(model.clone(), cx));
        cx.subscribe_in(&queue, window, |this, _, _: &Left, window, cx| {
            this.composer.update(cx, |composer, cx| composer.focus(window, cx));
        })
        .detach();
        let setup = cx.new(|cx| SetupPanel::new(model.clone(), cx));
        let permits = cx.new(|cx| Permits::new(model.clone(), Shows::Here, window, cx));
        let mode = cx.new(|cx| ModePicker::new(model.clone(), Side::BelowLeft, cx));
        cx.observe(&mode, |_, _, cx| cx.notify()).detach();
        let reviews = reviews(&model, cx);
        cx.observe(&reviews, |_, _, cx| cx.notify()).detach();
        let settings = Settings::load();
        let changes = cx.new(|cx| ChangesPanel::new(model.clone(), files.clone(), cx));
        let (asked, panel) = (answers.clone(), changes.clone());
        Self {
            foot: cx.new(|cx| ExternalFoot::new(model.clone(), cx)),
            removing: None,
            activity: cx.new(|cx| Activity::new(model.clone(), cx)),
            dag: cx.new(|cx| Dag::new(model.clone(), asked, panel, window, cx)),
            changes,
            conversation,
            composer,
            queue,
            setup,
            permits,
            mode,
            answers,
            model,
            files,
            manager,
            reviews,
            menu: None,
            spot: Rc::default(),
            phases: keep(ScrollHandle::new(), Part::Interface, cx),
            changes_hidden: settings.changes_hidden,
            expanded: false,
            side: settings.side_width,
            saving: Task::ready(()),
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let moved = self.conversation.update(cx, |talk, cx| talk.sync(cx));
        self.composer.update(cx, |composer, cx| composer.sync(cx));
        let model = self.model.read(cx);
        if let Some(id) = model.active.filter(|_| model.view == View::Workflow) {
            self.mode.update(cx, |mode, cx| mode.follow(id.into(), cx));
        }
        let model = self.model.read(cx);
        let expanded = model.expanded();
        let was = std::mem::replace(&mut self.expanded, expanded);
        if !moved {
            let talks = model.tab() == Tab::Talk && !model.viewing && model.file_beside().is_none();
            match (was, expanded) {
                (false, true) => self.changes.update(cx, |changes, cx| changes.focus(window, cx)),
                (true, false) if talks => {
                    self.composer.update(cx, |composer, cx| composer.focus(window, cx));
                }
                _ => {}
            }
            return;
        }
        (self.menu, self.removing) = (None, None);
        let model = self.model.read(cx);
        if let Some((job, node)) = model.selection().filter(|_| model.view == View::Workflow) {
            let at = job.nodes.iter().position(|n| n.spec.id == node.spec.id);
            return self.phases.scroll_to_item(at.unwrap_or(0));
        }
        if model.open.as_ref().is_some_and(|open| !open.inside.is_empty()) {
            return self.conversation.update(cx, |talk, cx| talk.focus(window, cx));
        }
        if !matches!(model.view, View::External(_)) {
            self.composer.update(cx, |composer, cx| composer.focus(window, cx));
        }
    }

    #[cfg(test)]
    pub fn permits(&self) -> &Entity<Permits> {
        &self.permits
    }

    pub fn mode(&self, cx: &App) -> Entity<ModePicker> {
        match self.model.read(cx).view {
            View::Workflow => self.mode.clone(),
            _ => self.composer.read(cx).mode().clone(),
        }
    }

    fn composes(&self, window: &Window, cx: &App) -> bool {
        let model = self.model.read(cx);
        let alone = model.file_beside().is_some() && self.room_beside(window).is_none();
        let says = model
            .open_one()
            .is_some_and(|(session, open)| open.inside.is_empty() && model.can(session.id).say);
        says && matches!(model.view, View::Session(_)) && model.tab() == Tab::Talk && !alone
    }

    pub fn attach(&self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            composer.attach(paths, cx);
            composer.focus(window, cx);
        });
    }

    #[cfg(test)]
    pub fn draft(&self, cx: &App) -> ((String, Vec<PathBuf>), gpui::FocusHandle) {
        self.composer.read(cx).draft(cx)
    }

    #[cfg(test)]
    pub fn found(&self, cx: &App) -> Option<(usize, Option<usize>)> {
        self.conversation.read(cx).tally(cx)
    }

    pub fn write(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            composer.write(text, cx);
            composer.focus(window, cx);
        });
    }

    pub fn talks(&self, window: &Window, cx: &App) -> bool {
        let model = self.model.read(cx);
        let tab = match model.view {
            _ if model.viewing => return false,
            View::Session(_) | View::External(_) => Some(model.tab()),
            View::Workflow if model.tab() == Tab::Graph => model.aside(),
            View::Workflow => Some(model.tab()),
            _ => None,
        };
        let room = model.file_beside().is_none() || self.room_beside(window).is_some();
        tab == Some(Tab::Talk) && room && self.conversation.read(cx).has_text(cx)
    }

    pub fn show_find(
        &self,
        from: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conversation.update(cx, |talk, cx| talk.show_find(from, window, cx));
    }

    pub fn hide_find(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.talks(window, cx) {
            return false;
        }
        let Some(from) = self.conversation.update(cx, |talk, cx| talk.hide_find(cx)) else {
            return false;
        };
        let model = self.model.read(cx);
        let says = model.open.as_ref().is_some_and(|open| open.inside.is_empty());
        match from {
            Some(from) => window.focus(&from, cx),
            None if says && matches!(model.view, View::Session(_)) => {
                self.composer.update(cx, |composer, cx| composer.focus(window, cx));
            }
            None => self.conversation.update(cx, |talk, cx| talk.focus(window, cx)),
        }
        true
    }

    pub fn shows_changes(&self, window: &Window, cx: &App) -> bool {
        let model = self.model.read(cx);
        let beside = !self.changes_hidden && roomy(center_width(window));
        let beside = beside && model.tab() == Tab::Talk && model.file_beside().is_none();
        model.expanded() || model.compared() && beside
    }

    pub fn toggle_changes(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.switch_changes(window, cx) {
            self.remember(cx);
        }
    }

    pub fn switch_changes(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let model = self.model.read(cx);
        if model.viewing || !model.compared() {
            return false;
        }
        self.changes_hidden = self.shows_changes(window, cx);
        let whole = !self.changes_hidden && !roomy(center_width(window));
        act(&self.model, cx, |m| {
            m.close_beside();
            m.show_tab(if whole { Tab::Changes } else { Tab::Talk });
        });
        cx.notify();
        true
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
        pane::wide(self.side, center_width(window))
    }

    pub fn room_beside(&self, window: &Window) -> Option<f32> {
        roomy(center_width(window)).then(|| self.side_width(window))
    }

    fn file(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        self.model.read(cx).file_beside()?;
        let alone = center_width(window) - 2. * pane::GAP;
        let width = self.room_beside(window).unwrap_or(alone);
        self.files.update(cx, |files, cx| files.fill(width, cx));
        let fill = StyleRefinement::default().size_full();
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
            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                if ev.click_count() == 2 {
                    this.resize(None, window, cx);
                }
            }))
            .child(pane::grip())
    }

    fn show_menu(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let away = |deed| !matches!(deed, Deed::Open | Deed::Files | Deed::Rename | Deed::Stop);
        let mut groups = self.manager.update(cx, |manager, cx| manager.choices(id, away, cx));
        let find = Choice::new("search", t!(finding.open), |window, cx| {
            window.dispatch_action(Box::new(FindInTalk), cx);
        });
        let find = find.keys(shortcut(&FindInTalk, cx)).enabled(self.talks(window, cx));
        groups.insert(0, vec![find]);
        self.open_menu(groups, window, cx);
    }

    fn open_menu(&mut self, groups: Vec<Vec<Choice>>, window: &mut Window, cx: &mut Context<Self>) {
        let menu = ContextMenu::open(self.spot.get(), groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    pub fn offers_security(&self, cx: &App) -> bool {
        let model = self.model.read(cx);
        let job = model.active_job().filter(|_| model.view == View::Workflow && model.online());
        let known = |job: &Job| self.reviews.read(cx).installed() || job.security().is_some();
        job.is_some_and(|job| {
            known(job) && job.can_be_secured() && model.delivery_of(job.id).is_none()
        })
    }

    pub fn show_security(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.offers_security(cx) {
            return;
        }
        let Some(job) = self.model.read(cx).active_job() else { return };
        let node = job.security();
        let now = node.and_then(|node| node.spec.kind.fix()).map(|fix| fix.max_attempts);
        let free = node.is_none_or(|node| node.status != NodeStatus::Running);
        let fresh = node.is_some_and(|n| n.status == NodeStatus::Queued && n.attempt == 0);
        let id = job.id;
        let choice = |icon, label, attempts: Option<u8>| {
            let model = self.model.clone();
            Choice::new(icon, label, move |_, cx| act(&model, cx, |m| m.secure(id, attempts)))
        };
        let limits = [
            (0, t!(security.only_review)),
            (1, t!(security.one_fix)),
            (2, t!(security.two_fixes)),
            (3, t!(security.three_fixes)),
            (5, t!(security.five_fixes)),
        ];
        let limits = limits.map(|(n, label)| {
            let icon = if now == Some(n) { "check" } else { "dome" };
            choice(icon, label, Some(n)).enabled(free)
        });
        let remove = node.map(|_| choice("close", t!(security.remove), None).enabled(fresh));
        self.open_menu(vec![limits.into(), remove.into_iter().collect()], window, cx);
    }

    fn tabs(
        &self,
        id: &'static str,
        all: &[Tab],
        current: Tab,
        name: impl Fn(Tab) -> String,
        go: fn(&mut Model, Tab),
    ) -> Option<Div> {
        let one = |tab: Tab| {
            let model = self.model.clone();
            button((id, tab as usize), name(tab), Look::Ghost, true)
                .h(px(26.))
                .px_2p5()
                .rounded(px(RADIUS_BADGE))
                .when(tab == current, |b| b.bg(veil(0.13)).text_color(COLOR_TEXT_PRIMARY))
                .on_click(move |_, _, cx| act(&model, cx, |m| go(m, tab)))
        };
        let bar = div().flex_none().p_0p5().flex().gap_0p5().rounded(px(RADIUS_PANEL_CONTROL));
        (all.len() > 1).then(|| bar.bg(veil(0.05)).children(all.iter().copied().map(one)))
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let model = self.model.read(cx);
        let tabs = self.tabs("tab", &model.tabs(), model.tab(), tab_name, Model::show_tab);
        let (title, under, state, actions): Title = match model.view {
            View::External(_) => self.external_header(cx)?,
            View::Watched(_) => self.watched_header(center_width(window) >= ONE_LINE, cx)?,
            View::Session(_) => {
                let session = model.open_one()?.0.clone();
                let (label, color) = look(model, &session);
                let on = model.running(session.id).and_then(address).map(|url| {
                    let tip = t!(serving.running_at, url = url);
                    div()
                        .id("project-on")
                        .aria_label(tip.clone())
                        .flex_none()
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(|s| s.bg(veil(0.1)))
                        .child(dot(COLOR_SEMANTIC_VERIFIED))
                        .tooltip(move |_, cx| tip_view(tip.clone().into(), cx))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleProject), cx);
                        })
                });
                let state = div().flex_none().flex().items_center().gap_1();
                let mode = model.held(session.id).filter(|_| !self.composes(window, cx));
                let state = state
                    .children(mode.map(|held| modes::mark(held.mode).mr_1()))
                    .children(on)
                    .child(badge(label, color).text_size(SMALL))
                    .into_any_element();
                let under = self.place(&session, window, cx).map(IntoElement::into_any_element);
                (session.title.clone(), under, Some(state), self.session_actions(&session, cx))
            }
            _ => {
                let wf = model.active_job()?.clone();
                let sent = model.delivery_of(wf.id).map(|d| delivered(&wf, d));
                let engines = engines(&wf);
                let about = [target(&wf), engines, elapsed(&wf)];
                let about = about.into_iter().filter(|text| !text.is_empty());
                let about = about.collect::<Vec<_>>().join(" · ");
                let under = muted().truncate().text_size(SMALL).child(about).into_any_element();
                (wf.spec.name.clone(), Some(under), sent, self.job_actions(&wf, cx))
            }
        };
        let name = div().truncate().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child(title);
        let name = div().flex_1().min_w_0().flex().flex_col().gap_0p5().child(name);
        let row = div().h(px(62.)).flex_none().flex().items_center().gap_3();
        let row = row.child(name.children(under)).children(state);
        let one_line = center_width(window) >= ONE_LINE;
        let (beside, below) = if one_line { (tabs, None) } else { (None, tabs) };
        Some(
            div()
                .flex_none()
                .pl_5()
                .pr_3()
                .flex()
                .flex_col()
                .text_size(TEXT)
                .child(row.children(beside).children(actions))
                .children(below.map(|tabs| tabs.self_start().ml(px(-4.)).mb_3())),
        )
    }

    fn sign(&self, id: SessionId, cx: &App) -> Option<Stateful<Div>> {
        let seen = self.reviews.read(cx).of(id).filter(|seen| seen.matters())?;
        let review = seen.review.as_ref().ok();
        let level = review.and_then(|review| review.level());
        let color = match level {
            Some(level) if !seen.old => color_of(level),
            None if !seen.old => COLOR_SEMANTIC_CHECKPOINT,
            _ => COLOR_TEXT_MUTED,
        };
        let names = review.map(|review| summary_of(review.findings.iter()));
        let names = names.filter(|names| !names.is_empty());
        let note = review.and_then(|review| review.note.clone());
        let about = [Some(told(&seen)), names].into_iter().flatten().chain(seen.since());
        let about = about.chain(seen.covers());
        let about = SharedString::from(about.chain(note).collect::<Vec<_>>().join("\n"));
        let sign = div()
            .id("findings")
            .flex_none()
            .h(px(20.))
            .px_1p5()
            .mx(px(-4.))
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_BADGE))
            .cursor_pointer()
            .hover(|s| s.bg(veil(0.1)))
            .tab_index(0)
            .focus_visible(|s| s.bg(veil(0.1)))
            .text_size(SMALL)
            .text_color(color)
            .aria_label(about.clone())
            .child(glyph(level.map_or("dome", sign_of), 14., color))
            .children(level.map(|_| seen.found().to_string()));
        Some(
            sign.tooltip(move |_, cx| tip_view(about.clone(), cx)).on_click(
                move |_, window, cx| window.dispatch_action(Box::new(ShowFindings(id)), cx),
            ),
        )
    }

    fn place(&self, session: &Session, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let model = self.model.read(cx);
        let worktree = model.worktree(session.worktree)?;
        let shared = match model.sharing(session) {
            0 => None,
            n => Some(t!(session.shared, n = n)),
        };
        let name = worktree.repo.file_name().unwrap_or_default().to_string_lossy();
        let text = |text: String| muted().min_w_0().max_w(px(200.)).truncate().child(text);
        let branch = match worktree.in_place {
            true => worktree.branch.clone(),
            false => format!("{} → {}", worktree.branch, worktree.base_branch),
        };
        let path = worktree.path.display().to_string();
        let folder = worktree.path.file_name().map(|name| name.to_string_lossy().into_owned());
        let folder = folder.unwrap_or_else(|| path.clone());
        let full = worktree.branch.clone();
        let branch_tip = branch.clone();
        let branch =
            self.copy(("branch", "branch"), branch, branch_tip, full, || t!(session.branch_copied));
        let folder = self
            .copy(("worktree", "folder"), folder, path.clone(), path, || t!(session.path_copied));
        let line = muted().min_w_0().flex().items_center().gap_3().text_size(SMALL);
        Some(
            line.child(text(name.into_owned()).flex_shrink(1.))
                .child(branch.max_w(px(260.)).flex_shrink(20.))
                .child(folder.max_w(px(260.)).flex_shrink(1000.))
                .children(self.changed(worktree.diff, window, cx))
                .children(self.sign(session.id, cx))
                .children(shared.map(|shared| text(shared).flex_shrink(200.))),
        )
    }

    fn changed(&self, diff: DiffStat, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let count = files(diff).filter(|_| self.model.read(cx).compared())?;
        let shown = self.shows_changes(window, cx);
        let does = |shown| if shown { t!(changes.hide) } else { t!(changes.show) };
        let label = t!(changes.line, files = count, added = diff.added, removed = diff.removed);
        let run = cx.entity();
        let lines = |n: u32, sign: &str, color| {
            (n > 0).then(|| div().text_color(color).child(format!("{sign}{n}")))
        };
        let item = keeps_focus(button("changes", "", Look::Ghost, true))
            .aria_label(format!("{label}. {}", does(shown)))
            .h(px(20.))
            .px_1p5()
            .mx(px(-4.))
            .gap_1()
            .rounded(px(RADIUS_BADGE))
            .text_size(SMALL)
            .font_weight(FontWeight::NORMAL)
            .when(shown, |b| b.bg(veil(0.11)))
            .child(glyph("changes", 13., COLOR_TEXT_MUTED))
            .child(count)
            .children(lines(diff.added, "+", COLOR_SEMANTIC_VERIFIED))
            .children(lines(diff.removed, "−", COLOR_SEMANTIC_FAULT))
            .tooltip(move |window, cx| {
                let does = does(run.read(cx).shows_changes(window, cx));
                tip_view([does, &shortcut(&ToggleChanges, cx)].join("  ").into(), cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_changes(window, cx)));
        Some(item.into_any_element())
    }

    fn session_actions(&self, session: &Session, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let id = session.id;
        let more = icon_button("more", "more", t!(session.more), Look::Ghost, true)
            .on_click(cx.listener(move |this, _, window, cx| this.show_menu(id, window, cx)));
        let files = icon_button("files", "files", t!(nav.files), Look::Ghost, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowFiles), cx));
        vec![files.into_any_element(), self.with_menu(more)]
    }

    fn with_menu(&self, more: Stateful<Div>) -> AnyElement {
        let more = more.when(self.menu.is_some(), |b| b.bg(veil(0.11)));
        let spot = self.spot.clone();
        let mark = canvas(
            move |bounds, _, _| spot.set(bounds.bottom_left() + point(px(0.), px(4.))),
            |_, _, _, _| {},
        );
        div()
            .relative()
            .flex_none()
            .child(mark.absolute().inset_0())
            .child(more)
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
            .into_any_element()
    }

    fn job_actions(&self, wf: &Job, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let model = self.model.read(cx);
        let (online, id, can) = (model.online(), wf.id, model.can(wf.id));
        let asks = wf.attentions();
        let waiting = asks.iter().filter(|a| a.kind != AttentionKind::Repair).count();
        let mut found =
            vec![self.mode.clone().into_any_element(), discard_button(&self.model, wf, cx)];
        if waiting > 0 {
            let model = self.model.clone();
            let look = Look::Solid(COLOR_SEMANTIC_CHECKPOINT);
            let next = button("next-need", t!(run.waiting, n = waiting), look, true)
                .on_click(move |_, _, cx| act(&model, cx, Model::next_need));
            found.push(next.into_any_element());
        }
        let broken = asks.last().filter(|a| a.kind == AttentionKind::Repair && can.retry);
        let broken = broken.and_then(|a| wf.node(&a.node).ok());
        found.extend(broken.map(|node| self.repair(id, node, online, cx)));
        if runs(wf) && can.cancel {
            let model = self.model.clone();
            let stop = button("cancel", t!(job_view.stop_ask), Look::Soft, online);
            let stop = stop.on_click(move |_, _, cx| {
                if online {
                    act(&model, cx, |m| m.ask(id, Loss::Stop));
                }
            });
            found.push(stop.into_any_element());
        }
        if self.offers_security(cx) {
            let more = icon_button("more", "more", t!(session.more), Look::Ghost, true)
                .on_click(cx.listener(|this, _, window, cx| this.show_security(window, cx)));
            found.push(self.with_menu(more));
        }
        found
    }

    fn repair(&self, id: JobId, node: &Node, online: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = (id, node.spec.id.clone());
        if rejected(node) {
            let model = self.model.clone();
            let look = Look::Solid(COLOR_SEMANTIC_FAULT);
            return button("main", t!(job_view.choose_phase), look, true)
                .on_click(move |_, _, cx| act(&model, cx, |m| m.open_step(key.clone(), Tab::Talk)))
                .into_any_element();
        }
        if !stopped(node) {
            let label = t!(job_view.retry_phase, phase = phase_name(node));
            return self.retry(label, Look::Solid(COLOR_SEMANTIC_FAULT), key, online, cx);
        }
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        button("resume", t!(job_view.continue_job), look, online)
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if online && ev.click_count() == 1 {
                    this.composer.update(cx, |composer, cx| composer.instruct(cx));
                    act(&this.model, cx, |m| m.resume(id));
                }
            }))
            .into_any_element()
    }

    fn retry(
        &self,
        label: String,
        look: Look,
        key: NodeKey,
        online: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        button("retry", label, look, online)
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if online && ev.click_count() == 1 {
                    this.composer.update(cx, |composer, cx| composer.instruct(cx));
                    act(&this.model, cx, |m| m.retry(key.clone()));
                }
            }))
            .into_any_element()
    }

    fn copy(
        &self,
        (id, icon): (&'static str, &'static str),
        text: String,
        tip: String,
        full: String,
        done: Hint,
    ) -> Stateful<Div> {
        let model = self.model.clone();
        div()
            .id(id)
            .tab_index(0)
            .aria_label(done())
            .min_w(px(13.))
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_BADGE))
            .tooltip(move |_, cx| tip_view(tip.clone().into(), cx))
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

    fn phases(&self, wf: &Job, node: &Node) -> Stateful<Div> {
        div()
            .id("phases")
            .flex_none()
            .px_5()
            .pb_2()
            .flex()
            .gap_1p5()
            .overflow_x_scroll()
            .track_scroll(&self.phases)
            .children(wf.nodes.iter().enumerate().map(|(ix, n)| {
                let (model, key) = (self.model.clone(), (wf.id, n.spec.id.clone()));
                phase(ix, n, n.spec.id == node.spec.id)
                    .flex_none()
                    .on_click(move |_, _, cx| act(&model, cx, |m| m.select(key.clone())))
            }))
    }

    fn step_header(&self, node: &Node, aside: Option<Tab>) -> Div {
        let color = node_color(node);
        let kind = match &node.spec.kind {
            NodeKind::Agent { engine, .. } => engine_label(engine),
            NodeKind::Command { .. } => t!(job_view.command).into(),
            NodeKind::Security { .. } => STARDOME.into(),
            NodeKind::Gate => t!(job_view.your_decision).into(),
        };
        let took = match (&node.spec.kind, node.started_at, node.attempt) {
            (NodeKind::Gate, ..) | (_, None, _) => None,
            (.., 0 | 1) => Some(node_elapsed(node)),
            (.., n) => Some(t!(job_view.attempt_took, n = n, time = node_elapsed(node))),
        };
        let about = [Some(kind), took].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let name = div().truncate().font_weight(FontWeight::SEMIBOLD).child(phase_name(node));
        let count = |tab| match (tab, node.tools(), node.diff.files) {
            (Tab::Activity, n, _) if n > 0 => format!("{} · {n}", tab_name(tab)),
            (Tab::Changes, _, n) if n > 0 => format!("{} · {n}", tab_name(tab)),
            _ => tab_name(tab),
        };
        let tabs = aside.and_then(|current| {
            let go = |m: &mut Model, tab| m.show_aside(Some(tab));
            self.tabs("step-tab", &step_tabs(node), current, count, go)
        });
        let model = self.model.clone();
        let close = aside.map(|_| {
            dismiss("close-step").on_click(move |_, _, cx| act(&model, cx, |m| m.show_aside(None)))
        });
        let row = div()
            .flex()
            .items_center()
            .gap_3()
            .child(sign(node_icon(node), color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(muted().truncate().text_size(SMALL).child(about)),
            )
            .child(badge(node_label(node), color).text_size(SMALL))
            .children(close);
        div()
            .flex_none()
            .map(|d| if aside.is_some() { d.pl_4() } else { d.pl_5() })
            .pr_3()
            .pt_3()
            .pb_2()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(TEXT)
            .line_height(LINE)
            .child(row)
            .children(tabs.map(|tabs| tabs.self_start()))
    }

    fn step_foot(&self, wf: &Job, node: &Node, inside: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let model = self.model.read(cx);
        let (online, can) = (model.online(), model.can(wf.id));
        let key = (wf.id, node.spec.id.clone());
        let asking = !node.questions.is_empty();
        let unsent = model.delivery_of(wf.id).is_none();
        let in_card = asking && can.answer && inside && self.dag.read(cx).answers();
        let answers = asking && can.answer && !in_card;
        let form = if answers { self.answers.form(&key, &self.model, cx) } else { None };
        let agent = matches!(node.spec.kind, NodeKind::Agent { .. }) && unsent && !asking;
        let note = match node {
            node if stopped(node) => Some(t!(job_view.stopped_note).to_owned()),
            node if rejected(node) => Some(t!(job_view.fix_note).to_owned()),
            node if node.status == NodeStatus::Checkpoint => skipped_before(wf),
            _ if in_card => Some(t!(job_view.answer_in_card).to_owned()),
            _ if agent => Some(t!(job_view.directive_note).to_owned()),
            _ => None,
        };
        let stuck = node.spec.kind.is_security() && node.status == NodeStatus::Checkpoint;
        let main = !stuck && wf.attentions().iter().any(|a| a.node == node.spec.id);
        let again = wf.clone().retry(&node.spec.id).ok().filter(|_| !main && can.retry);
        let again = again.map(|requeued| {
            let label = match requeued.len() - 1 {
                0 => t!(job_view.repeat).to_owned(),
                n => t!(job_view.repeat_with_next, n = n),
            };
            self.retry(label, Look::Soft, key, online, cx)
        });
        let wide = || div().w_full().max_w(px(TEXT_W));
        let line = || div().flex_none().w_full().flex().justify_center().px_6().text_size(TEXT);
        let mut found = vec![];
        if let Some(form) = form {
            let card = waiting_card().p_4().flex().flex_col().gap_3();
            let card = card.child(muted().child(t!(job_view.needs_answers))).child(form);
            found.push(line().pb_4().child(wide().child(card)));
        }
        if note.is_some() || again.is_some() {
            let note = muted().flex_1().min_w(px(180.)).text_size(SMALL).children(note);
            let row = wide().flex().flex_wrap().items_center().gap_2().child(note);
            let line = line().pt_2().pb(px(if agent { 8. } else { 16. }));
            found.push(line.child(row.children(again)));
        }
        if agent {
            found.push(div().flex_none().child(self.composer.clone()));
        }
        found
    }

    fn step(
        &self,
        (tab, aside, graph): (Tab, bool, bool),
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let (wf, node) = model.selection().map(|(wf, node)| (wf.clone(), node.clone()))?;
        let body = match tab {
            Tab::Activity => self.fit_activity(width, cx),
            Tab::Changes => self.fit_changes(width, cx),
            Tab::Talk | Tab::Graph => {
                self.composer.update(cx, |composer, _| composer.fit(width));
                let foot = self.step_foot(&wf, &node, graph, cx);
                let talk = div().flex_1().min_h_0().child(self.conversation.clone());
                let column = div().size_full().flex().flex_col().child(talk);
                column.children(foot).into_any_element()
            }
        };
        let page = div().size_full().flex().flex_col();
        let page = page.when(!aside, |d| d.child(self.phases(&wf, &node)));
        let page = page.child(self.step_header(&node, aside.then_some(tab)));
        Some(page.child(div().flex_1().min_h_0().child(body)).into_any_element())
    }

    fn fit_activity(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        self.activity.update(cx, |activity, _| activity.fit(width));
        self.activity.clone().into_any_element()
    }

    fn fit_changes(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        self.changes.update(cx, |changes, _| changes.fit(width));
        self.changes.clone().into_any_element()
    }

    fn talk(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let open = model.open_one();
        let inside = open.is_some_and(|(_, open)| !open.inside.is_empty());
        let repo = model.repo();
        let says = open.is_some_and(|(session, _)| model.can(session.id).say);
        self.composer.update(cx, |composer, _| composer.fit(width));
        let column = div().size_full().flex().flex_col();
        let column = column.child(div().flex_1().min_h_0().child(self.conversation.clone()));
        if inside || !says {
            return column.into_any_element();
        }
        let tray = self.composer.read(cx).tray().clone();
        let composer = div().flex_none().child(self.composer.clone());
        let comments = self.composer.update(cx, |composer, cx| composer.comments(cx));
        let column = column
            .child(self.permits.clone())
            .child(self.setup.clone())
            .child(self.queue.clone())
            .children(comments);
        drops(&tray, repo, column.child(composer)).into_any_element()
    }
}

pub fn tab_name(tab: Tab) -> String {
    let name = match tab {
        Tab::Talk => t!(run.talk),
        Tab::Graph => t!(run.graph),
        Tab::Activity => t!(job_view.activity),
        Tab::Changes => t!(changes.title),
    };
    name.to_owned()
}

impl Render for RunView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.mode.update(cx, |mode, _| mode.fit(center_width(window) < NARROW));
        let Some(header) = self.header(window, cx) else {
            return div().size_full().child(placeholder(t!(session.reading)));
        };
        let model = self.model.read(cx);
        let (view, tab, aside) = (model.view, model.tab(), model.aside());
        let (center, width) = (center_width(window), self.side_width(window));
        let (room, whole) = (roomy(center), center - 2. * pane::GAP);
        let beside = match (view, tab) {
            (View::Session(_), Tab::Talk) => {
                let shown = self.shows_changes(window, cx);
                let file = self.file(window, cx);
                let alone = file.is_some() && !room;
                let changes = || side(width).child(self.fit_changes(width, cx));
                file.or_else(|| shown.then(changes)).map(|side| (side, alone))
            }
            (View::Workflow, Tab::Graph) => aside.and_then(|tab| {
                let width = if room { width } else { whole };
                let step = self.step((tab, true, room), width, cx)?;
                Some((side(width).child(step), !room))
            }),
            (View::Watched(_), _) => {
                let width = if room { width } else { whole };
                self.watched_side(cx).map(|panel| (side(width).child(panel), !room))
            }
            _ => None,
        };
        let (beside, alone) = beside.map_or((None, false), |(side, alone)| (Some(side), alone));
        let taken = if beside.is_some() { width + pane::GAP } else { 0. };
        let left = center - taken;
        let main = (!alone).then(|| match (view, tab) {
            (View::External(_), tab) => {
                self.dag.update(cx, |dag, cx| dag.fit(left, window, cx));
                self.external_page(tab, cx)
                    .unwrap_or_else(|| placeholder(t!(session.reading)).into_any_element())
            }
            (View::Watched(_), _) => {
                self.dag.update(cx, |dag, cx| dag.fit(left, window, cx));
                self.watched_page(cx)
                    .unwrap_or_else(|| placeholder(t!(session.reading)).into_any_element())
            }
            (View::Workflow, Tab::Graph) => {
                self.dag.update(cx, |dag, cx| dag.fit(left, window, cx));
                self.dag.clone().into_any_element()
            }
            (View::Workflow, tab) => self
                .step((tab, false, false), center, cx)
                .unwrap_or_else(|| placeholder(t!(job_view.gone)).into_any_element()),
            (_, Tab::Activity) => self.fit_activity(center, cx),
            (_, Tab::Changes) => self.fit_changes(center, cx),
            _ => self.talk(left, cx),
        });
        let beside = beside.map(|side| side.when(room, |d| d.child(self.handle(cx))));
        let engine = self.composer.read(cx).engine().clone();
        let modes = [self.mode.clone(), self.composer.read(cx).mode().clone()];
        let page = engine::closing(&engine, div(), cx);
        let page = modes.iter().fold(page, |page, mode| modes::closing(mode, page, cx));
        let below = !self.composes(window, cx);
        page.size_full()
            .flex()
            .flex_col()
            .text_size(TEXT)
            .line_height(LINE)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<Resizing>, window, cx| {
                        let width = ev.bounds.right() - ev.event.position.x;
                        this.resize(Some(units(width) - pane::GAP), window, cx);
                    }))
                    .when(alone, |d| d.pl_3())
                    .children(main.map(|main| div().flex_1().min_w_0().h_full().child(main)))
                    .children(beside),
            )
            .when(below, |d| d.child(self.permits.clone()))
    }
}
