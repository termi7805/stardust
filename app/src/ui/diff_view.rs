use std::ops::Range;

use gpui::{
    Context, Div, Entity, FontWeight, ScrollStrategy, StyledText, UniformListScrollHandle, Window,
    div, font, prelude::*, px, uniform_list,
};
use stardust_core::{DeliveryKind, NodeKind};
use stardust_texts::t;

use super::{act, input::TextInput, phases::*, shell::center_width, watch, widgets::*};
use crate::{
    diff::{LineKind, Row},
    model::{Approval, Changes, DiffState, Model, NodeKey},
    text::short_commit,
    theme::*,
};

const GUTTER: f32 = 56.;
const MAX_WARNINGS: usize = 6;

pub struct DiffView {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
    rejecting: Option<NodeKey>,
    reason: Entity<TextInput>,
}

impl DiffView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::DIFF | Changes::VIEW | Changes::STATUS | Changes::JOBS;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                if this.rejecting.is_some() && this.rejecting != model.read(cx).selected {
                    this.rejecting = None;
                    this.reason.update(cx, |input, cx| input.set_text("", cx));
                }
            }
        })
        .detach();
        let reason = cx.new(|cx| TextInput::new(|| t!(review.reason_hint), 2, cx));
        Self { model, scroll: UniformListScrollHandle::new(), rejecting: None, reason }
    }

    fn reload(&self, label: &'static str) -> impl IntoElement + use<> {
        let model = self.model.clone();
        button("reload", label, Look::Soft, true)
            .on_click(move |_, _, cx| act(&model, cx, Model::open_diff))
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
        let approval = model.approval();
        let (wf, node) = model.selection()?;
        if approval == Approval::None {
            return None;
        }
        let delivery = wf.delivers_on_approve(&node.spec.id).then_some(wf.spec.delivery);
        let branch = &wf.spec.base_branch;
        let repo = wf.spec.repo.display();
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
        let ready = matches!(approval, Approval::Ready { .. });
        let label = match (&approval, delivery) {
            (Approval::Sent, _) => t!(review.approving).to_owned(),
            (_, Some(DeliveryKind::Merge)) => {
                t!(review.approve_merge, branch = ellipsis(branch, 28))
            }
            (_, Some(DeliveryKind::PullRequest)) => t!(review.approve_pull_request).to_owned(),
            (_, None) => t!(review.approve).to_owned(),
        };
        let key = (wf.id, node.spec.id.clone());
        let can_reject = model.online() && approval != Approval::Sent;
        let rejecting = self.rejecting.as_ref() == Some(&key);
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
        let warnings = model.diff.as_ref().map_or(vec![], |d| match &d.state {
            DiffState::Ready { text, .. } => text.borrow().warnings.clone(),
            _ => vec![],
        });
        let truncated = model.diff.as_ref().and_then(|d| match d.state {
            DiffState::Ready { truncated: true, .. } => Some(d.accept_truncated),
            _ => None,
        });
        let (approve, accept) = (self.model.clone(), self.model.clone());
        let color = COLOR_SEMANTIC_CHECKPOINT;
        Some(
            div()
                .flex_none()
                .mx_4()
                .mb_3()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(fade(color, 0.08))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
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
                                .child(effect)
                                .children(
                                    hint.map(|h| div().text_color(COLOR_TEXT_MUTED).child(h)),
                                ),
                        )
                        .when(!rejecting, |d| {
                            d.child(
                                button("reject", t!(review.reject_ask), Look::Soft, can_reject)
                                    .on_click(open),
                            )
                        })
                        .when(!rejecting, |d| {
                            d.child(button("approve", label, Look::Solid(color), ready).on_click(
                                move |ev, _, cx| {
                                    if ev.click_count() == 1 {
                                        act(&approve, cx, Model::approve);
                                    }
                                },
                            ))
                        }),
                )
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
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(self.reason.clone()))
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
                .when(!warnings.is_empty(), |d| {
                    let hidden = warnings.len().saturating_sub(MAX_WARNINGS);
                    d.child(
                        div()
                            .text_color(COLOR_SEMANTIC_FAULT)
                            .child(t!(review.warnings))
                            .children(warnings.into_iter().take(MAX_WARNINGS).map(|(file, w)| {
                                div()
                                    .font_family(mono())
                                    .truncate()
                                    .child(format!("{file}: {}", w()))
                            }))
                            .when(hidden > 0, |d| d.child(t!(review.more_warnings, n = hidden))),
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
}

fn ellipsis(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &s[..cut]),
        None => s.to_owned(),
    }
}

fn line_look(kind: LineKind) -> (gpui::Rgba, gpui::Rgba) {
    let none = fade(COLOR_SURFACE_VOID, 0.);
    match kind {
        LineKind::File => (COLOR_TEXT_PRIMARY, COLOR_SURFACE_ELEVATED),
        LineKind::Meta => (COLOR_SYNTAX_COMMENT, none),
        LineKind::Warning => (COLOR_SEMANTIC_FAULT, fade(COLOR_SEMANTIC_FAULT, 0.1)),
        LineKind::Hunk => (COLOR_SYNTAX_KEYWORD, veil(0.03)),
        LineKind::Added => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_VERIFIED, 0.13)),
        LineKind::Removed => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_FAULT, 0.15)),
        LineKind::Context => (COLOR_TEXT_MUTED, none),
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (gate, view) = (self.gate(cx), cx.entity_id());
        let model = self.model.read(cx);
        let Some((wf, node)) = model.selection() else {
            return placeholder(t!(changes.choose_phase)).into_any_element();
        };
        let scope = match node.spec.kind {
            NodeKind::Gate if wf.delivered.is_some() => t!(changes.delivered),
            NodeKind::Gate => t!(changes.to_deliver),
            _ => t!(changes.of_phase),
        };
        let stat = diff_stat(node);
        let files = node.diff.files;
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
                let font_id = window.text_system().resolve_font(&font(mono()));
                let char_w = window.text_system().ch_advance(font_id, SMALL).unwrap_or(px(8.));
                let room = center_width(window) - GUTTER - 30.;
                text.borrow_mut().wrap((room / f32::from(char_w)) as usize);
                let (rows, truncated, text) = (text.borrow().len(), *truncated, text.clone());
                if rows == 0 {
                    placeholder(t!(changes.none))
                } else {
                    let list = uniform_list(
                        "diff",
                        rows + truncated as usize,
                        move |range: Range<usize>, _, cx| {
                            let text = text.borrow();
                            text.look(&range, view, cx);
                            range
                                .map(|ix| {
                                    if ix >= text.len() {
                                        let (kind, text) = (LineKind::Hunk, t!(changes.missing));
                                        return row(Row {
                                            kind,
                                            text,
                                            number: None,
                                            styles: vec![],
                                        });
                                    }
                                    row(text.row(ix))
                                })
                                .collect()
                        },
                    );
                    div().size_full().child(list.track_scroll(&self.scroll).size_full())
                }
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(36.))
                    .flex_none()
                    .px_5()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(div().text_color(COLOR_TEXT_MUTED).child(scope))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .font_family(mono())
                            .text_size(SMALL)
                            .text_color(COLOR_TEXT_MUTED)
                            .child(t!(common.files, n = files))
                            .child(stat),
                    ),
            )
            .children(gate)
            .child(div().flex_1().min_h_0().pb_3().font_family(mono()).text_size(SMALL).child(body))
            .into_any_element()
    }
}

fn row(line: Row) -> Div {
    let (color, background) = line_look(line.kind);
    div()
        .h(ROW)
        .w_full()
        .flex()
        .whitespace_nowrap()
        .bg(background)
        .text_color(color)
        .child(
            div()
                .w(px(GUTTER))
                .flex_none()
                .pr_3()
                .text_right()
                .text_color(COLOR_SYNTAX_COMMENT)
                .children(line.number.map(|n| n.to_string())),
        )
        .child(StyledText::new(line.text.to_owned()).with_highlights(line.styles))
}
