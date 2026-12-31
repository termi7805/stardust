use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*,
};
use stardust_core::{Attention, AttentionKind, Delivery, Job, Node, NodeStatus};
use stardust_texts::t;

use super::{
    NewSession, accounts, act,
    answer::Answers,
    discard::discard_button,
    external::{self, origin},
    modes,
    permits::{Permits, Shows},
    phases::*,
    project::session_row,
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Held, Model, Tab, current, github_url, rejected, stopped},
    scale,
    talk::Session,
    text::{self, explain, first_line, short_commit},
    theme::*,
};

pub struct Work {
    model: Entity<Model>,
    answers: Answers,
    permits: Entity<Permits>,
}

impl Work {
    pub fn new(
        model: Entity<Model>,
        answers: Answers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mask =
            Changes::JOBS | Changes::SESSIONS | Changes::STATUS | Changes::SYSTEM | Changes::CLOCK;
        watch(&model, mask, cx);
        let permits = cx.new(|cx| Permits::new(model.clone(), Shows::All, window, cx));
        cx.observe(&permits, |_, _, cx| cx.notify()).detach();
        Self { model, answers, permits }
    }

    fn open(
        &self,
        id: &'static str,
        label: &'static str,
        look: Look,
        (wf, node): (&Job, &Node),
        tab: Tab,
    ) -> Stateful<Div> {
        let (model, key) = (self.model.clone(), (wf.id, node.spec.id.clone()));
        button(id, label, look, true)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_step(key.clone(), tab)))
    }

    fn needs(&self, wf: &Job, attention: &Attention, first: bool, cx: &mut App) -> Div {
        let (label, color) = attention_look(wf, attention);
        let key = (wf.id, attention.node.clone());
        let Ok(node) = wf.node(&attention.node) else { return div() };
        let phase = &phase_name(node);
        let look = || if first { Look::Solid(color) } else { Look::Soft };
        let on = (wf, node);
        let detail = |label| self.open("detail", label, Look::Ghost, on, Tab::Talk);
        let (sentence, mut buttons) = match attention.kind {
            AttentionKind::Decide => (
                t!(work.needs_decision, phase = phase),
                vec![detail(t!(work.see_context)).into_any_element()],
            ),
            AttentionKind::Review => {
                let files = t!(work.changed_files, n = node.diff.files);
                let trouble = node.verdict.as_ref().and_then(|told| told.trouble.as_ref());
                let sentence = if let Some(trouble) = trouble {
                    format!("{phase}: {}", first_line(&explain(trouble)))
                } else if wf.delivers_on_approve(&node.spec.id) {
                    t!(work.ready, files = files, delivery = delivery(wf))
                } else {
                    t!(work.waits_approval, phase = phase, files = files)
                };
                let review = self.open("review", t!(job_view.review), look(), on, Tab::Changes);
                (sentence, vec![review.into_any_element()])
            }
            AttentionKind::Repair if rejected(node) => (
                t!(work.rejected).to_owned(),
                vec![
                    self.open("detail", t!(job_view.choose_phase), look(), on, Tab::Talk)
                        .into_any_element(),
                ],
            ),
            AttentionKind::Repair if stopped(node) => {
                let (model, id) = (self.model.clone(), wf.id);
                let online = model.read(cx).online();
                let look = if first { Look::Solid(COLOR_ACCENT_CERENKOV) } else { Look::Soft };
                let resume = button("resume", t!(job_view.continue_job), look, online).on_click(
                    move |ev, _, cx| {
                        if online && ev.click_count() == 1 {
                            act(&model, cx, |m| m.resume(id))
                        }
                    },
                );
                let sentence = t!(work.stopped, phase = phase);
                (
                    sentence,
                    vec![detail(t!(work.see_detail)).into_any_element(), resume.into_any_element()],
                )
            }
            AttentionKind::Repair => {
                let (model, key) = (self.model.clone(), key.clone());
                let online = model.read(cx).online();
                let retry =
                    button("retry", t!(common.retry), look(), online).on_click(move |ev, _, cx| {
                        if online && ev.click_count() == 1 {
                            act(&model, cx, |m| m.retry(key.clone()))
                        }
                    });
                let sentence = match node.attempt {
                    0 | 1 => t!(work.failed, phase = phase),
                    n => t!(work.failed_attempt, phase = phase, n = n),
                };
                (
                    sentence,
                    vec![detail(t!(work.see_detail)).into_any_element(), retry.into_any_element()],
                )
            }
        };
        let error = match attention.kind {
            AttentionKind::Repair if !stopped(node) => {
                node.error.as_ref().map(|e| first_line(&explain(e)))
            }
            _ => None,
        };
        if attention.kind == AttentionKind::Repair {
            buttons.insert(0, discard_button(&self.model, wf, cx));
            let ask = node.error.as_ref().and_then(accounts::sign_in);
            buttons.extend(ask.map(IntoElement::into_any_element));
        }
        let form = self.answers.form(&key, &self.model, cx);
        panel()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(badge(label, color).text_size(SMALL))
                    .child(title(wf))
                    .child(muted().flex_none().child(target(wf)))
                    .child(muted().flex_none().child(text::ago(attention.since))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(sentence).children(error.map(|e| {
                        div()
                            .truncate()
                            .font_family(mono())
                            .text_size(SMALL)
                            .text_color(COLOR_SEMANTIC_FAULT)
                            .child(e)
                    })))
                    .child(div().flex_none().flex().gap_2().children(buttons)),
            )
            .children(form)
    }

    fn running(&self, wf: &Job, held: Option<Held>) -> Stateful<Div> {
        let mode = held.and_then(|held| modes::sign(("mode-sign", wf.id.0), held.mode));
        let now = current(wf);
        let done = wf.nodes.iter().filter(|n| n.status == NodeStatus::Verified).count();
        let doing = match now.status {
            NodeStatus::Queued => t!(work.queued).to_owned(),
            _ => activity(now),
        };
        let (model, id) = (self.model.clone(), wf.id);
        panel()
            .id(("running", id.0))
            .tab_index(0)
            .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
            .cursor_pointer()
            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_job(id)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(title(wf))
                    .children(mode)
                    .child(muted().flex_none().child(target(wf)))
                    .child(numbers().child(elapsed(wf))),
            )
            .when(now.attempt > 0 || done > 0, |d| d.child(strip(wf)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mark(now))
                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(phase_name(now)))
                    .child(muted().flex_1().min_w_0().truncate().child(doing))
                    .child(muted().flex_none().child(t!(
                        work.phases_done,
                        done = done,
                        total = wf.nodes.len()
                    ))),
            )
    }

    fn waiting(&self, model: &Model, session: &Session) -> Stateful<Div> {
        let (target, id) = (self.model.clone(), session.id);
        let row = session_row(&self.model, model, session);
        if model.setup_waits(id) {
            return row;
        }
        row.child(
            icon_button(("attend", id.0), "check", t!(work.set_aside), Look::Ghost, true).on_click(
                move |_, _, cx| {
                    cx.stop_propagation();
                    act(&target, cx, |m| m.attend(id));
                },
            ),
        )
    }

    fn outside(&self, model: &Model) -> Vec<AnyElement> {
        let needs = model.external_needs().enumerate();
        let card = needs.map(|(ix, (id, run, step, need))| {
            let asks = external::asks(run, step, need);
            let (target, step) = (self.model.clone(), step.info.id.clone());
            let look = Look::Soft;
            let open = button(("external-need", ix), t!(external.review), look, true).on_click(
                move |_, _, cx| {
                    act(&target, cx, |m| {
                        m.open_external(id);
                        m.choose_external_step(step.clone());
                    });
                },
            );
            let name = div().flex_1().min_w_0().truncate().text_size(TITLE);
            let name = name.font_weight(FontWeight::SEMIBOLD);
            let name = name.child(text::clean(run.title(), text::NAME_CHARS));
            let row = div().flex().items_center().gap_3().child(origin(run)).child(name);
            panel().child(row.child(open)).child(muted().truncate().child(asks)).into_any_element()
        });
        card.collect()
    }

    fn calm(&self, cx: &App) -> Div {
        let model = self.model.read(cx);
        let (name, color, text, detail) = if !model.online() {
            ("alert", COLOR_SEMANTIC_FAULT, t!(service.offline), t!(work.offline_note))
        } else {
            ("check", COLOR_SEMANTIC_VERIFIED, t!(work.nothing), t!(work.nothing_note))
        };
        div().py_2().flex().items_center().gap_3().child(sign(name, color)).child(
            div()
                .child(div().font_weight(FontWeight::MEDIUM).child(text))
                .child(muted().child(detail)),
        )
    }

    fn first_time(&self) -> Div {
        let step = |name: &'static str, title: &'static str, detail: &'static str| {
            div().flex().items_center().gap_3p5().child(sign(name, COLOR_ACCENT_CERENKOV)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(muted().child(detail)),
            )
        };
        div()
            .mx_auto()
            .mt(px(64.))
            .w(px(560.))
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .child(
                        div()
                            .mb_1p5()
                            .text_size(HEADLINE)
                            .line_height(px(30.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!(work.first_title)),
                    )
                    .child(muted().child(t!(work.first_note))),
            )
            .child(step("edit", t!(work.say), t!(work.say_note)))
            .child(step("activity", t!(work.watch), t!(work.watch_note)))
            .child(step("check", t!(work.decide), t!(work.decide_note)))
            .child(
                div().flex().child(
                    button("first", t!(work.start), Look::Solid(COLOR_ACCENT_CERENKOV), true)
                        .h(px(34.))
                        .px_4()
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx)),
                ),
            )
    }
}

fn panel() -> Div {
    card().px_4().py_3p5().flex().flex_col().gap_2p5()
}

fn numbers() -> Div {
    muted().flex_none().flex().gap_3().font_family(mono()).text_size(SMALL)
}

fn title(wf: &Job) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(TITLE)
        .font_weight(FontWeight::SEMIBOLD)
        .child(wf.spec.name.clone())
}

pub fn delivered(wf: &Job, delivery: &Delivery) -> AnyElement {
    let result = delivery.result.clone();
    let branch = &wf.spec.base_branch;
    if github_url(&result) {
        let label = match result.rsplit_once("/pull/") {
            Some((_, number)) => t!(work.pull_request_open, n = number, branch = branch),
            None => t!(work.open_github).to_owned(),
        };
        let open = button(("pr", wf.id.0), label, Look::Soft, true)
            .text_color(COLOR_ACCENT_CERENKOV)
            .child(glyph("link", 14., COLOR_ACCENT_CERENKOV))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&result)
            });
        return open.into_any_element();
    }
    let commit = short_commit(&result).to_owned();
    let text = t!(work.merged, branch = branch, commit = commit);
    badge(text, COLOR_SEMANTIC_VERIFIED).text_size(SMALL).into_any_element()
}

fn section(name: &'static str, count: usize, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child(name))
        .child(badge(count.to_string(), color).text_size(SMALL))
}

impl Render for Work {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("work-scroll", window, cx);
        let model = self.model.read(cx);
        let page = |content: Div| {
            div()
                .id("work")
                .size_full()
                .track_scroll(&scroll)
                .overflow_y_scroll()
                .child(content.mx_auto().w_full().max_w(px(1000.)).px_6().py_6())
        };
        let ready = model.online() && model.system.is_some();
        if ready && model.jobs.is_empty() && model.sessions.is_empty() && model.externals.is_empty()
        {
            return page(self.first_time());
        }
        let count = model.pending();
        let asked = !model.permits().is_empty();
        let waiting: Vec<_> = model.pending_sessions().map(|s| self.waiting(model, s)).collect();
        let asks = |s: &Session| model.setup_waits(s.id) || model.wants_permit(s.id);
        let talking = model.sessions.iter().rev().filter(|s| !s.status.waiting() && !asks(s));
        let talking: Vec<_> = talking.map(|s| session_row(&self.model, model, s)).collect();
        let outside = self.outside(model);
        let groups = model.groups();
        let running: Vec<_> =
            groups.running.iter().map(|w| self.running(w, model.held(w.id))).collect();
        let needs: Vec<_> = groups.needs.into_iter().map(|(w, a)| (w.clone(), a)).collect();
        let mut cards = vec![];
        for (ix, (wf, attention)) in needs.iter().enumerate() {
            let card = self.needs(wf, attention, ix == 0, cx);
            let id = SharedString::from(format!("needs-{}-{}", wf.id, attention.node));
            cards.push(div().id(id).child(card));
        }
        let block = || div().flex().flex_col().gap_2p5();
        let list = |rows: Vec<_>| (!rows.is_empty()).then(|| card().p_1().children(rows));
        let working = running.len() + talking.len();
        page(
            div()
                .flex()
                .flex_col()
                .gap_8()
                .child(
                    block()
                        .child(section(t!(nav.needs_you), count, COLOR_SEMANTIC_CHECKPOINT))
                        .when(count == 0, |d| d.child(self.calm(cx)))
                        .when(asked, |d| d.child(self.permits.clone()))
                        .children(cards)
                        .children(outside)
                        .children(list(waiting)),
                )
                .when(working > 0, |d| {
                    d.child(
                        block()
                            .child(section(t!(job.running), working, COLOR_SEMANTIC_RUNNING))
                            .children(running)
                            .children(list(talking)),
                    )
                }),
        )
    }
}
