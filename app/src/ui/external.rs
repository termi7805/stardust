use std::collections::HashMap;

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FontWeight, Rgba, Stateful, Window, div,
    prelude::*,
};
use stardust_core::run::{Ask, Id, Need, Order, Outcome, Run, Status, Step, StepKind};
use stardust_texts::t;

use super::{
    act,
    conversation::TEXT_W,
    input::{Hint, TextInput},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Decision, Model, program},
    text::{BLOCK_CHARS, LINE_CHARS, NAME_CHARS, clean, clean_block, explain},
    theme::*,
};

const FOOT_H: f32 = 420.;

pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::Pending => t!(external.pending),
        Status::Working => t!(external.working),
        Status::Waiting => t!(external.waiting),
        Status::Ended(Outcome::Done) => t!(external.done),
        Status::Ended(Outcome::Stopped) => t!(external.stopped),
        Status::Ended(Outcome::Failed) => t!(external.failed),
        Status::Ended(Outcome::Limit) => t!(external.limit),
        Status::Ended(Outcome::Skipped) => t!(external.skipped),
    }
}

pub fn status_color(status: Status) -> Rgba {
    match status {
        Status::Pending => COLOR_TEXT_MUTED,
        Status::Working => COLOR_ACCENT_CERENKOV,
        Status::Waiting | Status::Ended(Outcome::Limit) => COLOR_SEMANTIC_CHECKPOINT,
        Status::Ended(Outcome::Done) => COLOR_SEMANTIC_VERIFIED,
        Status::Ended(Outcome::Stopped | Outcome::Skipped) => COLOR_SYNTAX_COMMENT,
        Status::Ended(Outcome::Failed) => COLOR_SEMANTIC_FAULT,
    }
}

pub fn look(run: &Run) -> (&'static str, Rgba) {
    if !run.connected() && run.closed_at().is_none() {
        return (t!(external.offline), COLOR_TEXT_MUTED);
    }
    (status_label(run.status()), status_color(run.status()))
}

pub fn origin(run: &Run) -> Div {
    badge(t!(external.badge, program = program(run)), COLOR_SEMANTIC_CHECKPOINT).text_size(SMALL)
}

pub fn asks(run: &Run, step: &Step, need: &Need) -> String {
    let (program, step) = (program(run), clean(&step.info.name, NAME_CHARS));
    match need.ask {
        Ask::Approve { .. } | Ask::Permission { .. } => {
            t!(external.asks_approval, program = program, step = step)
        }
        Ask::Questions { .. } => t!(external.asks_answer, program = program, step = step),
    }
}

pub struct ExternalFoot {
    model: Entity<Model>,
    say: Entity<TextInput>,
    to: Option<(u32, Id)>,
    drafts: HashMap<(u32, Id), String>,
    fields: HashMap<Decision, Vec<Entity<TextInput>>>,
}

impl ExternalFoot {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::SESSIONS | Changes::TALK | Changes::STATUS | Changes::VIEW;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, _, changes: &Changes, cx| {
            if changes.intersects(Changes::SESSIONS | Changes::TALK | Changes::VIEW) {
                this.sync(cx);
            }
        })
        .detach();
        let say = cx.new(|cx| TextInput::new(|| t!(session.placeholder), 1, cx));
        Self { model, say, to: None, drafts: HashMap::new(), fields: HashMap::new() }
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let mut open: HashMap<Decision, (usize, bool)> = HashMap::new();
        for run in &model.externals {
            let stardust_core::run::RunId::External(id) = run.id() else { continue };
            for (step, need) in run.needs() {
                let count = match &need.ask {
                    Ask::Questions { questions } => (questions.len(), false),
                    Ask::Approve { .. } | Ask::Permission { .. } => (1, true),
                };
                open.insert((id, step.info.id.clone(), need.id.clone()), count);
            }
        }
        let shown = model.external_shown().map(|(id, _)| id);
        let to = shown.zip(model.external_step().map(|step| step.info.id.clone()));
        let kept = |run: u32| model.external(run).is_some();
        self.drafts.retain(|(run, _), _| kept(*run));
        self.fields.retain(|decision, _| open.contains_key(decision));
        for (decision, (count, approves)) in open {
            self.fields.entry(decision).or_insert_with(|| {
                let hint: Hint =
                    if approves { || t!(external.reason) } else { || t!(answer.placeholder) };
                let field = |_| cx.new(|cx| TextInput::new(hint, if approves { 1 } else { 2 }, cx));
                (0..count).map(field).collect()
            });
        }
        let unsaid = self.model.update(cx, |m, _| std::mem::take(&mut m.unsaid));
        if to != self.to {
            let text = self.say.read(cx).text().to_owned();
            if let Some(old) = std::mem::replace(&mut self.to, to.clone())
                && !text.is_empty()
            {
                self.drafts.insert(old, text);
            }
            let draft = to.and_then(|to| self.drafts.remove(&to)).unwrap_or_default();
            self.say.update(cx, |say, cx| say.set_text(draft, cx));
        }
        for (run, step, text) in unsaid {
            let to = (run, step);
            if self.to.as_ref() != Some(&to) {
                self.drafts.insert(to, text);
            } else if self.say.read(cx).text().is_empty() {
                self.say.update(cx, |say, cx| say.set_text(text, cx));
            }
        }
        cx.notify();
    }

    fn decide(&mut self, decision: &Decision, ask: &Ask, yes: bool, cx: &mut Context<Self>) {
        let Some(fields) = self.fields.get(decision) else { return };
        let texts: Vec<_> =
            fields.iter().map(|field| field.read(cx).text().trim().to_owned()).collect();
        let (step, need) = (decision.1.clone(), decision.2.clone());
        let order = match ask {
            Ask::Questions { .. } if texts.iter().any(String::is_empty) => return,
            Ask::Questions { questions } if questions.len() == 1 => {
                Order::Answer { step, need, text: texts.join("") }
            }
            Ask::Questions { questions } => {
                let all = questions.iter().zip(&texts);
                let all: Vec<_> = all.map(|(asked, said)| format!("{asked}\n{said}")).collect();
                Order::Answer { step, need, text: all.join("\n\n") }
            }
            Ask::Approve { commit } if yes => Order::Approve { step, need, commit: commit.clone() },
            Ask::Approve { .. } => Order::Reject { step, need, reason: texts.join("") },
            Ask::Permission { .. } => Order::Decide {
                step,
                need,
                decision: if yes {
                    stardust_core::PermissionDecision::AllowOnce
                } else {
                    stardust_core::PermissionDecision::Deny
                },
            },
        };
        act(&self.model, cx, |m| m.decide_outside(decision.clone(), order));
    }

    fn need(
        &self,
        (id, run, step, need): (u32, &Run, &Step, &Need),
        cx: &mut Context<Self>,
    ) -> Div {
        let model = self.model.read(cx);
        let (can, online) = (model.can(run.id()), model.online());
        let decision = (id, step.info.id.clone(), need.id.clone());
        let sent = model.decided(&decision);
        let program = program(run);
        let approves = matches!(need.ask, Ask::Approve { .. });
        let able = if approves { can.approve } else { can.answer };
        let title = asks(run, step, need);
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(origin(run))
            .child(div().min_w_0().font_weight(FontWeight::SEMIBOLD).child(title));
        let card = waiting_card().p_4().flex().flex_col().gap_3().child(head);
        let card = card.when(approves, |d| {
            d.child(muted().text_size(SMALL).child(t!(external.not_reviewed, program = program)))
        });
        let fields = self.fields.get(&decision).filter(|_| able && !sent);
        let questions = match &need.ask {
            Ask::Questions { questions } => questions.as_slice(),
            Ask::Approve { .. } | Ask::Permission { .. } => &[],
        };
        let card = card.children(questions.iter().enumerate().map(|(ix, question)| {
            let field = fields.and_then(|fields| fields.get(ix));
            let asked = div().font_weight(FontWeight::MEDIUM);
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(asked.child(clean_block(question, BLOCK_CHARS)))
                .children(field.cloned())
        }));
        if sent {
            return card.child(muted().child(t!(external.sent)));
        }
        if !able {
            let connected = run.connected();
            return card.when(connected, |d| d.child(muted().child(t!(external.unanswerable))));
        }
        let choose = |id: &'static str, label: String, look, yes: bool, cx: &mut Context<Self>| {
            let (decision, ask) = (decision.clone(), need.ask.clone());
            button(id, label, look, online).on_click(cx.listener(
                move |this, ev: &ClickEvent, _, cx| {
                    if online && ev.click_count() == 1 {
                        this.decide(&decision, &ask, yes, cx);
                    }
                },
            ))
        };
        let solid = Look::Solid(COLOR_SEMANTIC_CHECKPOINT);
        if !approves {
            let answer = choose("answer", t!(external.answer).into(), solid, true, cx);
            return card.child(div().flex().child(answer));
        }
        let approve = t!(external.approve, program = program);
        let approve = choose("approve", approve, solid, true, cx);
        let reject = choose("reject", t!(external.reject).into(), Look::Soft, false, cx);
        card.children(fields.and_then(|fields| fields.first()).cloned())
            .child(div().flex().flex_wrap().gap_2().child(approve).child(reject))
    }

    fn ask(
        &self,
        id: &'static str,
        label: &'static str,
        run: u32,
        order: Order,
        online: bool,
    ) -> Stateful<Div> {
        let model = self.model.clone();
        button(id, label, Look::Soft, online).on_click(move |ev, _, cx| {
            if online && ev.click_count() == 1 {
                act(&model, cx, |m| m.ask_outside(run, order.clone()));
            }
        })
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.say.read(cx).text().trim().to_owned();
        let Some((id, step)) = self.to.clone().filter(|_| !text.is_empty()) else { return };
        if act(&self.model, cx, |m| m.say_outside(id, step, text)) {
            self.say.update(cx, |say, cx| say.set_text("", cx));
        }
    }

    fn speak(&self, run: &Run, online: bool, cx: &mut Context<Self>) -> Div {
        let label = t!(external.say, program = program(run));
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        let send = icon_button("send", "send", t!(session.send), look, online);
        let send = send.on_click(cx.listener(move |this, _, _, cx| {
            if online {
                this.send(cx);
            }
        }));
        let write = div().flex_1().min_w_0().child(self.say.clone());
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted().text_size(SMALL).child(label))
            .child(div().flex().items_center().gap_2().child(write).child(send))
    }
}

impl Render for ExternalFoot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let shown = model.external_shown().map(|(id, run)| (id, run.clone()));
        let (Some((id, run)), step) = (shown, model.external_step().cloned()) else {
            return div().id("external-foot");
        };
        let (can, online) = (model.can(run.id()), model.online());
        let talk = model.outside().and_then(|outside| outside.talk.as_ref());
        let result = talk.and_then(|talk| talk.said().result.as_ref()).filter(|r| !r.is_empty());
        let result = result.map(|result| clean_block(result, BLOCK_CHARS));
        let mut rows: Vec<AnyElement> = vec![];
        let error = step.as_ref().and_then(|step| step.current()?.ended.as_ref()?.error.as_ref());
        rows.extend(
            error.map(|e| fault(&clean_block(&explain(e), BLOCK_CHARS)).into_any_element()),
        );
        rows.extend(result.map(|text| muted().child(text).into_any_element()));
        let here = step.as_ref().map(|step| &step.info.id);
        for (step, need) in run.needs().filter(|(step, _)| Some(&step.info.id) == here) {
            rows.push(self.need((id, &run, step, need), cx).into_any_element());
        }
        let program = program(&run);
        let note = match (run.closed_at(), run.connected()) {
            (Some(_), _) => Some(t!(external.closed_note, program = program)),
            (None, false) => Some(t!(external.offline_note, program = program)),
            (None, true) => None,
        };
        rows.extend(note.map(|note| muted().text_size(SMALL).child(note).into_any_element()));
        if let Some(step) = step.filter(|_| run.closed_at().is_none()) {
            let to = || step.info.id.clone();
            let working = matches!(step.status(), Status::Working | Status::Waiting);
            let interrupt = (can.interrupt && working).then(|| {
                let order = Order::Interrupt { step: to() };
                self.ask("interrupt", t!(external.interrupt), id, order, online)
            });
            let retry = (can.retry && step.is_over()).then(|| {
                self.ask("retry", t!(external.retry), id, Order::Retry { step: to() }, online)
            });
            if interrupt.is_some() || retry.is_some() {
                let row = div().flex().gap_2().children(interrupt).children(retry);
                rows.push(row.into_any_element());
            }
            let hears = step.info.parent.is_none() || !step.is_over();
            if can.say && step.info.kind == StepKind::Agent && hears {
                rows.push(self.speak(&run, online, cx).into_any_element());
            }
        }
        let some = !rows.is_empty();
        let column = div().w_full().max_w(px(TEXT_W)).flex().flex_col().gap_3().children(rows);
        div()
            .id("external-foot")
            .flex_none()
            .w_full()
            .max_h(px(FOOT_H))
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .px_6()
            .when(some, |d| d.pt_2().pb_4())
            .text_size(TEXT)
            .child(column)
    }
}

pub fn step_name(step: &Step) -> String {
    let name = clean(&step.info.name, LINE_CHARS);
    match step.current().map_or(1, |now| now.number) {
        0 | 1 => name,
        n => format!("{name} · {}", t!(external.attempt, n = n)),
    }
}
