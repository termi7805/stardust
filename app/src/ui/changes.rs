use std::{cell::RefCell, sync::Arc};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, Stateful, Window,
    div, prelude::*,
};
use stardust_core::{
    DeliveryKind, DeliveryState, Job, Node, NodeKind, NodeStatus, Problem, SessionId, Worktree,
    WorktreeError,
};
use stardust_review::pending_lines;
use stardust_texts::t;

use super::{
    act,
    diff_list::{
        DiffList, NextFinding, Owner, PreviousFinding, Shown,
        findings::{Dismissed, Found},
    },
    file_view::{
        FileView, Touched,
        findings::{color_of, sign_of},
    },
    input::TextInput,
    pane::edge,
    phases::*,
    reviews::{Reviews, Seen, reviews, told},
    shortcuts::shortcut,
    watch,
    widgets::*,
};
use crate::{
    diff::DiffText,
    files::Root,
    model::{Approval, Changes, DiffState, Model, NodeKey, Tab, View, github_url},
    talk::SessionStatus,
    text::{live, sentence, short_commit},
    theme::*,
};

const MAX_WARNINGS: usize = 6;
const NARROW: f32 = 440.;
const MOST_DOUBTS: usize = 2;
const MOST_TOLD: usize = 20;
const LEAST: f32 = 96.;

pub struct ChangesPanel {
    model: Entity<Model>,
    files: Entity<FileView>,
    list: Entity<DiffList>,
    width: f32,
    rejecting: Option<NodeKey>,
    reason: Entity<TextInput>,
    reviews: Entity<Reviews>,
    confirming: Option<Confirming>,
}

#[derive(PartialEq)]
enum Confirming {
    Approve(NodeKey, String),
    Deliver(SessionId, String, DeliveryKind),
}

enum Reviewing {
    Working,
    Running,
    Never,
    Ready(Arc<Seen>),
}

impl ChangesPanel {
    pub fn new(model: Entity<Model>, files: Entity<FileView>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::DIFF | Changes::VIEW | Changes::STATUS | Changes::JOBS;
        let mask = mask | Changes::SESSIONS | Changes::TALK | Changes::COMMENTS;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                let model = model.read(cx);
                this.confirming.take_if(|asked| match asked {
                    Confirming::Approve(key, _) => model.selected.as_ref() != Some(key),
                    Confirming::Deliver(id, ..) => model.view != View::Session(*id),
                });
            }
            if changes.intersects(Changes::VIEW)
                && this.rejecting.is_some()
                && this.rejecting != model.read(cx).selected
            {
                this.rejecting = None;
                this.reason.update(cx, |input, cx| input.set_text("", cx));
            }
        })
        .detach();
        cx.subscribe(&files, |_, _, _: &Touched, cx| cx.notify()).detach();
        let reason = cx.new(|cx| TextInput::new(|| t!(review.reason_hint), 2, cx));
        let list = cx.new(|cx| DiffList::new(model.clone(), cx));
        cx.subscribe(&list, |this, _, _: &Dismissed, cx| {
            this.reviews.update(cx, |reviews, cx| reviews.look_open(cx));
        })
        .detach();
        let reviews = reviews(&model, cx);
        cx.observe(&reviews, |_, _, cx| cx.notify()).detach();
        let (rejecting, confirming) = (None, None);
        Self { model, files, list, width: 0., rejecting, reason, reviews, confirming }
    }

    pub fn fit(&mut self, width: f32) {
        self.width = width;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.list.focus_handle(cx), cx);
    }

    fn whole(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = |expanded| if expanded { t!(changes.beside) } else { t!(viewer.whole) };
        let expanded = self.model.read(cx).expanded();
        let (icon, tab) = match expanded {
            true => ("restore", Tab::Talk),
            false => ("maximize", Tab::Changes),
        };
        let model = self.model.clone();
        keeps_focus(icon_button("whole", icon, label(expanded), Look::Ghost, true))
            .size(px(26.))
            .tooltip(move |_, cx| tip_view(label(model.read(cx).expanded()).into(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                act(&this.model, cx, |m| m.show_tab(tab));
            }))
            .into_any_element()
    }

    pub fn reject(&mut self, key: NodeKey, cx: &mut Context<Self>) {
        (self.rejecting, self.confirming) = (Some(key), None);
        cx.notify();
    }

    fn seen(&self, cx: &App) -> Option<Reviewing> {
        let (model, reviews) = (self.model.read(cx), self.reviews.read(cx));
        if !reviews.installed() {
            return None;
        }
        let (working, running, seen) = match model.view {
            View::Session(_) => {
                let (session, open) = model.open_one()?;
                open.diff.as_ref()?;
                let working = session.status == SessionStatus::Working;
                (working, reviews.is_reviewing(session.id), reviews.of(session.id))
            }
            _ => {
                let gate = model.gate()?;
                (false, reviews.is_reviewing_gate(&gate), reviews.of_gate(&gate))
            }
        };
        Some(match seen {
            _ if running => Reviewing::Running,
            Some(seen) => Reviewing::Ready(seen),
            None if working => Reviewing::Working,
            None => Reviewing::Never,
        })
    }

    fn blocks(&self, cx: &App) -> usize {
        match self.seen(cx) {
            Some(Reviewing::Ready(seen)) => seen.blocks,
            _ => 0,
        }
    }

    fn found(&self, in_session: bool, cx: &App) -> Option<Found> {
        let Some(Reviewing::Ready(seen)) = self.seen(cx) else { return None };
        let review = seen.review.as_ref().ok().filter(|_| self.reviews.read(cx).in_code())?;
        let (review, blocks) = (review.clone(), seen.blocks > 0);
        (!review.findings.is_empty()).then_some(Found { review, in_session, blocks })
    }

    fn review(&mut self, cx: &mut Context<Self>) {
        let session = match self.model.read(cx).view {
            View::Session(id) => Some(id),
            _ => None,
        };
        self.reviews.update(cx, |reviews, cx| match session {
            Some(id) => reviews.ask(id, cx),
            None => reviews.ask_gate(true, cx),
        });
    }

    pub fn approve(&mut self, key: &NodeKey, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Approval::Ready { commit, .. } = model.approval(key) else { return };
        let here = model.gate().is_some_and(|gate| gate.key == *key);
        if here && self.blocks(cx) > 0 {
            (self.confirming, self.rejecting) = (None, None);
            act(&self.model, cx, |m| m.open_step(key.clone(), Tab::Changes));
            self.confirming = Some(Confirming::Approve(key.clone(), commit));
            return cx.notify();
        }
        act(&self.model, cx, |m| m.approve(key));
    }

    fn confirm(&self, cx: &Context<Self>) -> Div {
        let back = button("not-now", t!(review.back), Look::Ghost, true);
        let back = back.on_click(cx.listener(|this, _, _, cx| {
            this.confirming = None;
            cx.notify();
        }));
        let go_on = button("go-on", t!(review.go_on), Look::Soft, self.model.read(cx).online());
        let go_on = go_on.text_color(COLOR_SEMANTIC_FAULT).on_click(cx.listener(
            |this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() != 1 || !this.model.read(cx).online() {
                    return;
                }
                match this.confirming.take() {
                    Some(Confirming::Approve(key, commit)) => act(&this.model, cx, |m| {
                        let ready = Approval::Ready { node: key.clone(), commit };
                        if m.approval(&key) == ready {
                            m.approve(&key);
                        }
                    }),
                    Some(Confirming::Deliver(session, commit, kind)) => act(&this.model, cx, |m| {
                        let shown = m.open_one().filter(|(open, _)| open.id == session);
                        let shown = shown.and_then(|(_, open)| open.diff.as_ref());
                        if shown.is_some_and(|(shown, ..)| *shown == commit) {
                            m.deliver(kind);
                        }
                    }),
                    None => {}
                }
                cx.notify();
            },
        ));
        div().flex_none().flex().flex_wrap().justify_end().gap_2().child(back).child(go_on)
    }

    fn barrier(&self, cx: &App) -> Option<Div> {
        let text = match self.blocks(cx) {
            0 => return None,
            1 => t!(review.blocked_one).to_owned(),
            n => t!(review.blocked, n = n),
        };
        let icon = glyph("stardome", 16., COLOR_SEMANTIC_FAULT);
        let line = div().w_full().flex().items_start().gap_2().text_color(COLOR_SEMANTIC_FAULT);
        let line = line.child(div().flex_none().pt(px(2.)).child(icon));
        Some(line.child(div().flex_1().min_w_0().child(text)))
    }

    fn verdict(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let seen = self.seen(cx)?;
        let line = |text: String| (text, vec![], None, COLOR_TEXT_MUTED);
        let (since, doubts, solved) = match &seen {
            Reviewing::Ready(seen) => (seen.since(), seen.doubts(), seen.solved()),
            _ => (None, vec![], vec![]),
        };
        let (title, notes, level, color) = match &seen {
            Reviewing::Working => line(t!(reviews.when_done).into()),
            Reviewing::Running => line(t!(reviews.running).into()),
            Reviewing::Never => line(t!(reviews.not_yet).into()),
            Reviewing::Ready(seen) => {
                let review = seen.review.as_ref().ok();
                let level = review.and_then(|review| review.level());
                let said = review.into_iter().flat_map(|r| r.note.iter().chain(&r.remarks));
                let notes: Vec<_> = seen.covers().into_iter().chain(said.cloned()).collect();
                let color = match level {
                    Some(level) if !seen.old => color_of(level),
                    None if !seen.old && !seen.settled() => COLOR_SEMANTIC_CHECKPOINT,
                    _ => COLOR_TEXT_MUTED,
                };
                (told(seen), notes, level, color)
            }
        };
        let (again, found) = match &seen {
            Reviewing::Never => (Some(t!(reviews.start)), 0),
            Reviewing::Ready(seen) if seen.review.is_err() => (Some(t!(common.retry)), 0),
            Reviewing::Ready(seen) => {
                let found = if self.reviews.read(cx).in_code() { seen.found() } else { 0 };
                (seen.old.then_some(t!(reviews.again)), found)
            }
            _ => (None, 0),
        };
        let working = match self.model.read(cx).view {
            View::Session(id) => {
                let session = self.model.read(cx).session(id);
                session.is_some_and(|session| session.status == SessionStatus::Working)
            }
            _ => false,
        };
        let again = again.filter(|_| !working).map(|label| {
            let again = button("review-again", label, Look::Soft, true).h(px(24.)).px_2();
            again.text_size(SMALL).on_click(cx.listener(|this, _, _, cx| this.review(cx)))
        });
        let whole = since.iter().chain(&doubts).chain(solved.iter().take(MOST_TOLD));
        let about = whole.chain(&notes).map(String::as_str).collect::<Vec<_>>().join("\n");
        let about = gpui::SharedString::from(about);
        let short = (!notes.is_empty())
            .then(|| muted().line_clamp(2).text_ellipsis().child(notes.join(" ")));
        let more = doubts.len().saturating_sub(MOST_DOUBTS);
        let more = (more > 0).then(|| t!(reviews.more_doubts, n = more));
        let doubts = doubts.into_iter().take(MOST_DOUBTS).chain(more).map(|doubt| {
            div().line_clamp(2).text_ellipsis().text_color(COLOR_SEMANTIC_CHECKPOINT).child(doubt)
        });
        let text = div().flex_1().min_w_0().child(title).children(since);
        let text = text.children(doubts).children(short);
        let icon = glyph(level.map_or("dome", sign_of), 16., color);
        Some(
            div()
                .id("verdict")
                .flex_none()
                .px(edge(self.width))
                .pb_2()
                .flex()
                .items_start()
                .gap_2()
                .text_size(SMALL)
                .child(div().flex_none().pt(px(2.)).child(icon))
                .child(text)
                .children((found > 0).then(|| self.travel(found, cx)))
                .children(again)
                .when(!about.is_empty(), |d| d.tooltip(move |_, cx| tip_view(about.clone(), cx))),
        )
    }

    fn travel(&self, all: usize, cx: &mut Context<Self>) -> Div {
        let place = self.list.read(cx).place();
        let place = place.map(|at| t!(findings.place, n = at + 1, all = all));
        let (before, after) = (shortcut(&PreviousFinding, cx), shortcut(&NextFinding, cx));
        let arrow = |id, icon, label: &'static str, keys: gpui::SharedString, by| {
            let about = gpui::SharedString::from(format!("{label} ({keys})"));
            icon_button(id, icon, label, Look::Ghost, true)
                .size(px(24.))
                .tooltip(move |_, cx| tip_view(about.clone(), cx))
                .on_click(cx.listener(move |this, _, window, cx| this.go(by, window, cx)))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .children(place.map(|place| muted().pr_1().child(place)))
            .child(arrow("previous", "chevron-up", t!(findings.previous), before, -1))
            .child(arrow("next", "chevron", t!(findings.next), after, 1))
    }

    fn go(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| list.go(by, window, cx));
        cx.notify();
    }

    fn reload(&self, label: &'static str) -> impl IntoElement + use<> {
        let model = self.model.clone();
        button("reload", label, Look::Soft, true)
            .on_click(move |_, _, cx| act(&model, cx, Model::read_diff))
    }

    fn retry(&self, message: String, label: &'static str) -> Div {
        div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(COLOR_TEXT_MUTED)
            .child(message)
            .child(self.reload(label))
    }

    fn gate(&self, cx: &mut Context<Self>) -> Option<Div> {
        let model = self.model.read(cx);
        let (wf, node) = model.selection()?;
        let approval = model.approval(&(wf.id, node.spec.id.clone()));
        if approval == Approval::None {
            return None;
        }
        let delivery = wf.delivers_on_approve(&node.spec.id).then_some(wf.spec.delivery);
        let branch = &wf.spec.base_branch;
        let repo = short_path(&wf.spec.repo);
        let commit = node.commit.as_deref().map_or("—", short_commit);
        let effect = match delivery {
            Some(DeliveryKind::Merge) => {
                t!(review.will_merge, branch = branch, repo = repo)
            }
            Some(DeliveryKind::PullRequest) => t!(review.will_open_pull_request, branch = branch),
            None => t!(review.will_continue).into(),
        };
        let hint = match &approval {
            Approval::NeedsDiff => Some(t!(review.needs_diff)),
            Approval::Offline => Some(t!(review.offline)),
            Approval::Sent => Some(t!(review.sent)),
            _ => None,
        };
        let key = (wf.id, node.spec.id.clone());
        let can_reject = model.online() && approval != Approval::Sent;
        let rejecting = self.rejecting.as_ref() == Some(&key);
        let asked = Confirming::Approve(key.clone(), node.commit.clone().unwrap_or_default());
        let confirming = can_reject && self.confirming.as_ref() == Some(&asked) && !rejecting;
        let toggle = |to: Option<NodeKey>| {
            let this = cx.entity();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |this, cx| {
                    this.rejecting = to.clone();
                    cx.notify();
                })
            }
        };
        let (open, close) = (toggle(can_reject.then(|| key.clone())), toggle(None));
        let truncated = model.diff.as_ref().and_then(|d| match d.state {
            DiffState::Ready { truncated: true, .. } => Some(d.accept_truncated),
            _ => None,
        });
        let accept = self.model.clone();
        let confirm = confirming.then(|| self.confirm(cx));
        let color = COLOR_SEMANTIC_CHECKPOINT;
        Some(
            waiting_card()
                .min_h_0()
                .m_3()
                .p_3()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .id("effect")
                        .min_h(LINE)
                        .overflow_y_scroll()
                        .child(
                            div()
                                .flex()
                                .gap_1p5()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t!(review.commit))
                                .child(
                                    div()
                                        .font_family(mono())
                                        .text_color(color)
                                        .child(commit.to_owned()),
                                ),
                        )
                        .children(pending(wf))
                        .child(effect)
                        .children(hint.map(|h| div().text_color(COLOR_TEXT_MUTED).child(h)))
                        .children(self.barrier(cx).map(|barrier| barrier.pt_1())),
                )
                .children(confirm)
                .when(!rejecting && !confirming, |d| {
                    let reject = button("reject", t!(review.reject_ask), Look::Soft, can_reject);
                    let short = (self.width < NARROW).then_some(t!(review.approve_short));
                    let approve = approve_button(&cx.entity(), &self.model, wf, node, short, cx);
                    let choices = div().flex_none().flex().flex_wrap().justify_end().gap_2();
                    d.child(choices.child(reject.on_click(open)).child(approve))
                })
                .when(rejecting, |d| {
                    let send = cx.listener(move |this, _, _, cx| {
                        let reason = this.reason.read(cx).text().trim().to_owned();
                        if reason.is_empty() || !can_reject {
                            return;
                        }
                        act(&this.model, cx, |m| m.reject(key.clone(), reason));
                        this.rejecting = None;
                        this.reason.update(cx, |input, cx| input.set_text("", cx));
                        cx.notify();
                    });
                    d.child(self.reason.clone()).child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                button("keep", t!(review.back), Look::Ghost, true).on_click(close),
                            )
                            .child(
                                button("send", t!(review.reject), Look::Soft, can_reject)
                                    .text_color(COLOR_SEMANTIC_FAULT)
                                    .on_click(send),
                            ),
                    )
                })
                .when_some(truncated, |d, accepted| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(COLOR_SEMANTIC_FAULT)
                                    .child(t!(review.truncated)),
                            )
                            .child(
                                button("accept", t!(review.accept), Look::Soft, true)
                                    .aria_label(if accepted {
                                        t!(review.accepted)
                                    } else {
                                        t!(review.not_accepted)
                                    })
                                    .child(match accepted {
                                        true => glyph("check", 15., COLOR_SEMANTIC_VERIFIED),
                                        false => glyph("queued", 15., COLOR_TEXT_MUTED),
                                    })
                                    .on_click(move |_, _, cx| {
                                        act(&accept, cx, |m| m.accept_truncated(!accepted))
                                    }),
                            ),
                    )
                }),
        )
    }

    fn deliver(
        &self,
        worktree: &Worktree,
        (session, commit, truncated): (SessionId, &str, bool),
        cx: &mut Context<Self>,
    ) -> Div {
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
        let confirming = match &self.confirming {
            Some(Confirming::Deliver(asked, shown, _)) => *asked == session && shown == commit,
            _ => false,
        };
        let barrier = self.barrier(cx).filter(|_| ready && !merged);
        let confirm = confirming.then(|| self.confirm(cx));
        let deliver = |id, label, look, delivery| {
            let asked = (session, commit.to_owned());
            button(id, label, look, ready).on_click(cx.listener(
                move |this, ev: &gpui::ClickEvent, _, cx| {
                    if !ready || ev.click_count() != 1 {
                        return;
                    }
                    if this.blocks(cx) > 0 {
                        let (session, commit) = asked.clone();
                        this.confirming = Some(Confirming::Deliver(session, commit, delivery));
                        return cx.notify();
                    }
                    act(&this.model, cx, |m| m.deliver(delivery));
                },
            ))
        };
        let merge = t!(session.merge, branch = worktree.base_branch);
        div()
            .flex_none()
            .px_4()
            .py_3()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .children(why.map(|e| {
                let text = sentence(&Problem::from(e).into());
                muted().w_full().text_size(SMALL).child(text)
            }))
            .children(barrier)
            .children(request)
            .children(confirm)
            .when(sent.is_none() && !confirming, |d| {
                let label = t!(session.open_pull_request).into();
                d.child(deliver("pr", label, Look::Soft, DeliveryKind::PullRequest))
            })
            .when(!merged && !confirming, |d| {
                let look = Look::Solid(COLOR_SEMANTIC_VERIFIED);
                d.child(deliver("merge", merge, look, DeliveryKind::Merge))
            })
    }

    fn to_files(&self, root: Option<Root>, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let root = root.filter(|_| self.model.read(cx).tab() == Tab::Talk)?;
        let n = Some(self.files.read(cx).open_in(&root)).filter(|n| *n > 0)?;
        let unsaved = self.files.read(cx).unsaved_in(&root);
        let button = button("to-files", t!(session.open_files, n = n), Look::Soft, true);
        let button = button.when(unsaved, |d| d.child(dot(COLOR_SEMANTIC_CHECKPOINT))).gap_2();
        Some(button.on_click(cx.listener(|this, _, window, cx| {
            act(&this.model, cx, Model::open_beside);
            this.files.update(cx, |files, cx| files.focus(window, cx));
        })))
    }

    fn drawn(&self, shown: Shown, window: &Window, cx: &mut Context<Self>) -> Div {
        let commented = match shown.owner {
            Owner::Session(session) => !self.model.read(cx).comments_of(session).is_empty(),
            _ => false,
        };
        if shown.text.borrow().lines() == 0 && !commented {
            return placeholder(t!(changes.none));
        }
        self.list.update(cx, |list, cx| list.show(shown, self.width, window, cx));
        div().size_full().child(self.list.clone())
    }

    fn session(&self, window: &Window, cx: &mut Context<Self>) -> Option<Sheet> {
        let model = self.model.read(cx);
        let (session, open) = model.open_one()?;
        let (commit, text, truncated) = open.diff.clone()?;
        let id = session.id;
        let worktree = model.worktree(session.worktree)?.clone();
        let (owner, root) = (Owner::Session(session.id), Some(Root::new(&worktree.path)));
        let warnings = warnings(&text);
        let findings = self.found(true, cx);
        let shown = Shown { owner, text, truncated, root: root.clone(), findings };
        Some(Sheet {
            title: t!(changes.title),
            stat: files(worktree.diff).map(|n| div().child(n)),
            extra: self.to_files(root, cx).map(IntoElement::into_any_element),
            whole: Some(self.whole(cx)),
            warnings,
            truncated,
            body: self.drawn(shown, window, cx),
            foot: Some(self.deliver(&worktree, (id, &commit, truncated), cx).into_any_element()),
        })
    }

    fn step(&self, window: &Window, cx: &mut Context<Self>) -> Option<Sheet> {
        let foot = self.gate(cx).map(IntoElement::into_any_element);
        let model = self.model.read(cx);
        let (wf, node) = model.selection()?;
        let title = match node.spec.kind {
            NodeKind::Gate if model.delivery_of(wf.id).is_some() => t!(changes.delivered),
            NodeKind::Gate => t!(changes.to_deliver),
            _ if node.status == NodeStatus::Checkpoint => t!(changes.to_deliver),
            _ => t!(changes.of_phase),
        };
        let own = node.spec.kind == NodeKind::Gate || node.status != NodeStatus::Checkpoint;
        let stat = files(node.diff)
            .filter(|_| own)
            .map(|n| div().flex().gap_2().child(n).child(diff_stat(node)));
        let extra = node.commit.clone().map(|commit| self.commit(commit));
        let mut warnings = vec![];
        let body = match model.diff.as_ref().map(|d| &d.state) {
            None => placeholder(t!(changes.none_yet)),
            Some(DiffState::Loading) => placeholder(t!(changes.loading)),
            Some(DiffState::Failed(e)) => {
                self.retry(t!(changes.failed, error = e), t!(common.retry))
            }
            Some(DiffState::Outdated) => {
                self.retry(t!(changes.outdated).into(), t!(changes.load_current))
            }
            Some(DiffState::Ready { text, truncated }) => {
                warnings = self::warnings(text);
                let commit = node.commit.clone().unwrap_or_default();
                let shown = Shown {
                    owner: Owner::Phase((wf.id, node.spec.id.clone()), commit),
                    text: text.clone(),
                    truncated: *truncated,
                    root: model.phase_folder().map(Root::new),
                    findings: self.found(false, cx),
                };
                self.drawn(shown, window, cx)
            }
        };
        Some(Sheet { title, stat, extra, whole: None, warnings, truncated: false, body, foot })
    }

    fn commit(&self, commit: String) -> AnyElement {
        let model = self.model.clone();
        button("copy", short_commit(&commit).to_owned(), Look::Soft, true)
            .h(px(26.))
            .px_2()
            .rounded(px(RADIUS_BADGE))
            .font_family(mono())
            .text_size(SMALL)
            .child(glyph("copy", 14., COLOR_TEXT_MUTED))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(commit.clone()));
                act(&model, cx, |m| m.inform(live!(job_view.commit_copied)));
            })
            .into_any_element()
    }
}

fn pending(wf: &Job) -> Option<Div> {
    let verdict = wf.security()?.verdict.as_ref().filter(|verdict| !verdict.is_clean())?;
    let trouble = verdict.trouble.as_ref().map(sentence);
    let title = (verdict.count() > 0).then(|| t!(security.pending, n = verdict.count()));
    let lines = pending_lines(verdict).into_iter().zip(0..).map(|(line, ix)| {
        let blocks = verdict.findings.get(ix).is_some_and(|one| one.blocks);
        div()
            .text_size(SMALL)
            .text_color(if blocks { COLOR_SEMANTIC_FAULT } else { COLOR_TEXT_MUTED })
            .child(line)
    });
    let icon = glyph("dome", 16., COLOR_SEMANTIC_CHECKPOINT);
    let told = div().flex_1().min_w_0().flex().flex_col().gap_1();
    let told = told.children(trouble).children(title).children(lines);
    let icon = div().flex_none().pt(px(2.)).child(icon);
    Some(div().py_1().flex().items_start().gap_2().child(icon).child(told))
}

fn warnings(text: &RefCell<DiffText>) -> Vec<(String, &'static str)> {
    text.borrow().warnings.iter().map(|(file, why)| (file.clone(), why())).collect()
}

struct Sheet {
    title: &'static str,
    stat: Option<Div>,
    extra: Option<AnyElement>,
    whole: Option<AnyElement>,
    warnings: Vec<(String, &'static str)>,
    truncated: bool,
    body: Div,
    foot: Option<AnyElement>,
}

pub fn approve_button(
    changes: &Entity<ChangesPanel>,
    model: &Entity<Model>,
    wf: &Job,
    node: &Node,
    short: Option<&'static str>,
    cx: &App,
) -> Stateful<Div> {
    let key = (wf.id, node.spec.id.clone());
    let approval = model.read(cx).approval(&key);
    let delivery = wf.delivers_on_approve(&node.spec.id).then_some(wf.spec.delivery);
    let branch = &wf.spec.base_branch;
    let security = node.spec.kind.is_security();
    let label = match (&approval, delivery) {
        (Approval::Sent, _) => t!(review.approving).to_owned(),
        _ if security && short.is_some() => t!(security.go_on_short).to_owned(),
        _ if security => t!(security.go_on).to_owned(),
        _ if short.is_some() => short.unwrap_or_default().to_owned(),
        (_, Some(DeliveryKind::Merge)) => {
            t!(review.approve_merge, branch = ellipsis(branch, 28))
        }
        (_, Some(DeliveryKind::PullRequest)) => t!(review.approve_pull_request).to_owned(),
        (_, None) => t!(review.approve).to_owned(),
    };
    let ready = matches!(approval, Approval::Ready { .. });
    let changes = changes.clone();
    let look = Look::Solid(COLOR_SEMANTIC_CHECKPOINT);
    button("approve", label, look, ready).on_click(move |ev, _, cx| {
        if ready && ev.click_count() == 1 {
            changes.update(cx, |changes, cx| changes.approve(&key, cx));
        }
    })
}

fn ellipsis(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &s[..cut]),
        None => s.to_owned(),
    }
}

impl Render for ChangesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sheet = match self.model.read(cx).view {
            View::Session(_) => self.session(window, cx),
            _ => self.step(window, cx),
        };
        let Some(sheet) = sheet else { return placeholder(t!(changes.none)) };
        let verdict = self.verdict(cx);
        let least = if self.rejecting.is_some() { 0. } else { LEAST };
        let warn =
            || div().flex_none().px(edge(self.width)).pb_2().text_color(COLOR_SEMANTIC_FAULT);
        let warnings = sheet.warnings;
        let hidden = warnings.len().saturating_sub(MAX_WARNINGS);
        div()
            .key_context("Changes")
            .on_action(cx.listener(|this, _: &NextFinding, window, cx| this.go(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousFinding, window, cx| this.go(-1, window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(TEXT)
            .line_height(LINE)
            .child(
                div()
                    .h(px(44.))
                    .flex_none()
                    .px(edge(self.width))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(sheet.title),
                    )
                    .child(muted().flex_none().text_size(SMALL).children(sheet.stat))
                    .child(div().flex_1())
                    .children(sheet.extra)
                    .children(sheet.whole),
            )
            .children(verdict)
            .when(!warnings.is_empty(), |d| {
                let lines = warnings.into_iter().take(MAX_WARNINGS).map(|(file, why)| {
                    div()
                        .font_family(mono())
                        .text_size(SMALL)
                        .truncate()
                        .child(format!("{file}: {why}"))
                });
                d.child(
                    warn()
                        .id("warnings")
                        .max_h(px(88.))
                        .overflow_y_scroll()
                        .child(t!(review.warnings))
                        .children(lines)
                        .when(hidden > 0, |d| d.child(t!(review.more_warnings, n = hidden))),
                )
            })
            .when(sheet.truncated, |d| d.child(warn().child(t!(changes.too_many))))
            .child(div().flex_1().min_h(px(least)).overflow_hidden().child(sheet.body))
            .children(sheet.foot)
    }
}
