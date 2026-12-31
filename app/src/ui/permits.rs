use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FontWeight, ScrollHandle, SharedString, Stateful,
    Task, Window, div, prelude::*,
};
use stardust_core::{
    PermissionDecision::{self, *},
    run::{Id, RunId},
};
use stardust_texts::t;

use super::{act, conversation::TEXT_W, phases::phase_name, widgets::*};
use crate::{
    model::{Changes, Grant, Model, Permit, View, Wish},
    text::now_ms,
    theme::*,
};

pub const ARM_AFTER: Duration = Duration::from_millis(800);
const DETAIL_H: f32 = 220.;
const DETAIL_SHORT_H: f32 = 64.;
const SHORT: f32 = 640.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    Here,
    All,
}

pub struct Permits {
    model: Entity<Model>,
    shows: Shows,
    seen: Vec<(RunId, Id)>,
    scrolls: Vec<ScrollHandle>,
    armed: bool,
    arming: Task<()>,
}

pub fn title(permit: &Permit, model: &Model) -> String {
    let agent = model.asker(permit).map_or(t!(permit.someone), |backend| backend.label());
    match permit.wish() {
        Wish::Run => t!(permit.run, agent = agent),
        Wish::Change => t!(permit.change, agent = agent),
        Wish::Read => t!(permit.read, agent = agent),
        Wish::Browse => t!(permit.browse, agent = agent),
        Wish::Search => t!(permit.search, agent = agent),
        Wish::Prepare => t!(permit.prepare).into(),
        Wish::Phase => t!(permit.phase).into(),
        Wish::Other => t!(permit.other, agent = agent, tool = permit.tool),
    }
}

fn icon(wish: Wish) -> &'static str {
    match wish {
        Wish::Run | Wish::Prepare | Wish::Phase => "terminal",
        Wish::Change => "edit",
        Wish::Read => "file",
        Wish::Browse => "globe",
        Wish::Search => "search",
        Wish::Other => "tool",
    }
}

fn runs(wish: Wish) -> bool {
    matches!(wish, Wish::Run | Wish::Prepare | Wish::Phase)
}

fn grants(grant: Grant) -> &'static str {
    match grant {
        Grant::SameCommand => t!(permit.same_command),
        Grant::AnyFile => t!(permit.any_file),
        Grant::TheseFiles => t!(permit.these_files),
        Grant::SameRequest => t!(permit.same_request),
        Grant::AgentDecides => t!(permit.alike),
    }
}

impl Permits {
    pub fn new(
        model: Entity<Model>,
        shows: Shows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&model, |this, _, changes, cx| {
            let mask = Changes::SESSIONS | Changes::JOBS | Changes::STATUS;
            if changes.intersects(Changes::VIEW) {
                this.seen.clear();
            }
            if changes.intersects(mask | Changes::VIEW) {
                this.look(cx);
                cx.notify();
            }
            if changes.intersects(Changes::CLOCK) && !this.seen.is_empty() {
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && !this.seen.is_empty() {
                this.arm(cx);
            }
        })
        .detach();
        let mut this = Self {
            model,
            shows,
            seen: vec![],
            scrolls: vec![],
            armed: false,
            arming: Task::ready(()),
        };
        this.look(cx);
        this
    }

    fn shown(&self, cx: &gpui::App) -> (Vec<Permit>, usize) {
        let model = self.model.read(cx);
        match (self.shows, model.run()) {
            (Shows::All, _) if model.on(View::Work) => (model.permits().to_vec(), 0),
            (Shows::Here, Some(run)) if !model.viewing => {
                let all = model.permits_of(run).cloned().collect::<Vec<_>>();
                let more = all.len().saturating_sub(1);
                (all.into_iter().take(1).collect(), more)
            }
            _ => (vec![], 0),
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let now: Vec<_> = self.shown(cx).0.iter().map(Permit::key).collect();
        if now == self.seen {
            return;
        }
        self.scrolls = now.iter().map(|_| ScrollHandle::new()).collect();
        self.seen = now;
        if self.seen.is_empty() {
            (self.armed, self.arming) = (false, Task::ready(()));
        } else {
            self.arm(cx);
        }
    }

    fn arm(&mut self, cx: &mut Context<Self>) {
        self.armed = false;
        self.arming = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ARM_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                this.armed = true;
                cx.notify();
            });
        });
        cx.notify();
    }

    fn answer(
        &self,
        permit: &Permit,
        (id, label, look): (&'static str, &'static str, Look),
        decision: PermissionDecision,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let permit = permit.clone();
        let id = SharedString::from(format!("{id}-{}-{}", permit.run, permit.need));
        button(id, label, look, ready).when(ready, |button| {
            button.on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if this.armed && ev.click_count() <= 1 {
                    act(&this.model, cx, |m| m.decide_permit(&permit, decision));
                }
            }))
        })
    }

    fn about(&self, permit: &Permit, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let phase = match permit.run {
            RunId::Workflow(id) => model.job(id).and_then(|job| {
                let node = job.nodes.iter().find(|n| Id::from(&n.spec.id) == permit.step)?;
                Some(phase_name(node))
            }),
            _ => None,
        };
        let name = match (self.shows, permit.run) {
            (Shows::Here, _) => None,
            (_, RunId::Session(id)) => model.session(id).map(|session| session.title.clone()),
            (_, RunId::Workflow(id)) => model.job(id).map(|job| job.spec.name.clone()),
            (_, RunId::External(_)) => None,
        };
        let text = [name, phase].into_iter().flatten().collect::<Vec<_>>().join(" › ");
        let open = (self.shows == Shows::All).then(|| {
            let (target, run) = (self.model.clone(), permit.run);
            let id = SharedString::from(format!("open-{run}-{}", permit.need));
            button(id, t!(permit.open), Look::Ghost, true).on_click(move |_, _, cx| {
                act(&target, cx, |m| match run {
                    RunId::Session(id) => m.talk_to(id),
                    RunId::Workflow(id) => m.open_job(id),
                    RunId::External(id) => m.open_external(id),
                })
            })
        });
        (!text.is_empty()).then(|| {
            let line = muted().flex().items_center().gap_2().text_size(SMALL);
            let line = line.child(div().flex_1().min_w_0().truncate().child(text));
            line.children(open).into_any_element()
        })
    }

    fn card(
        &self,
        ix: usize,
        permit: &Permit,
        (more, short): (usize, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        let model = self.model.read(cx);
        let (wish, asker) = (permit.wish(), model.asker(permit));
        let sent = model.permit_sent(permit);
        let ready = self.armed && !sent && model.online();
        let seconds = permit.left(now_ms());
        let left = format!("{}:{:02}", seconds / 60, seconds % 60);
        let title = title(permit, model);
        let grant = permit.grant(asker);
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2p5()
            .child(match asker {
                Some(backend) => logo(backend, 18.),
                None => glyph(icon(wish), 17., COLOR_ACCENT_CERENKOV).into_any_element(),
            })
            .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                muted()
                    .flex_none()
                    .text_size(SMALL)
                    .font_features(even())
                    .child(t!(permit.left, time = left)),
            );
        let scroll = &self.scrolls[ix];
        let detail = div()
            .id(("permit-detail", ix))
            .aria_label(t!(permit.request))
            .max_h(px(if short { DETAIL_SHORT_H } else { DETAIL_H }))
            .overflow_y_scroll()
            .track_scroll(scroll)
            .px_3()
            .py_2p5()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(COLOR_SURFACE_VOID)
            .font_family(mono())
            .text_size(SMALL)
            .child(div().w_full().child(permit.detail.trim_end().to_owned()));
        let more_below = (scroll.max_offset().y > px(12.))
            .then(|| muted().text_size(SMALL).child(t!(permit.scroll)));
        let cut = permit.cut().then(|| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_size(SMALL)
                .text_color(COLOR_SEMANTIC_CHECKPOINT)
                .child(glyph("alert", 15., COLOR_SEMANTIC_CHECKPOINT))
                .child(div().flex_1().min_w_0().child(t!(permit.cut)))
        });
        let note = if runs(wish) { t!(permit.will_run) } else { t!(permit.will_do) };
        let note =
            [Some(note), (grant == Some(Grant::AgentDecides)).then(|| t!(permit.agent_decides))];
        let note = note.into_iter().flatten().collect::<Vec<_>>().join(" ");
        let solid = Look::Solid(COLOR_ACCENT_CERENKOV);
        let once = ("allow-once", t!(permit.once), solid);
        let session = grant.map(|grant| ("allow-session", grants(grant), Look::Soft));
        let deny = ("deny", t!(permit.deny), Look::Ghost);
        let once = self.answer(permit, once, AllowOnce, ready, cx);
        let mut session = session.map(|look| self.answer(permit, look, AllowSession, ready, cx));
        let deny = self.answer(permit, deny, Deny, ready, cx);
        let buttons = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(once)
            .when(!short, |d| d.children(session.take()).child(div().flex_1()))
            .children(sent.then(|| muted().text_size(SMALL).child(t!(permit.sent))))
            .child(deny)
            .children(session);
        card()
            .w_full()
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .border_color(fade(COLOR_ACCENT_CERENKOV, 0.5))
            .text_size(TEXT)
            .line_height(LINE)
            .children(self.about(permit, cx))
            .child(head)
            .child(detail)
            .children(more_below)
            .children(cut)
            .child(muted().text_size(SMALL).child(note))
            .child(buttons)
            .when(more > 0, |d| d.child(muted().text_size(SMALL).child(t!(permit.more, n = more))))
    }

    #[cfg(test)]
    pub fn is_armed(&self) -> bool {
        self.armed
    }
}

impl Render for Permits {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (shown, more) = self.shown(cx);
        let short = window.viewport_size().height < px(SHORT);
        let ready = shown.len() == self.scrolls.len();
        let shown = if ready { shown } else { vec![] };
        let cards =
            shown.iter().enumerate().map(|(ix, permit)| self.card(ix, permit, (more, short), cx));
        let cards = cards.collect::<Vec<_>>();
        if cards.is_empty() {
            return div().into_any_element();
        }
        match self.shows {
            Shows::All => div().flex().flex_col().gap_2p5().children(cards).into_any_element(),
            Shows::Here => div()
                .id("permits")
                .flex_shrink(1.)
                .min_h_0()
                .overflow_y_scroll()
                .w_full()
                .px_6()
                .py_2()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div().w_full().flex_none().max_w(px(TEXT_W)).flex().flex_col().children(cards),
                )
                .into_any_element(),
        }
    }
}
