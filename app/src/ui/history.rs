use gpui::{
    AnyElement, Context, Div, FontWeight, Rgba, SharedString, Stateful, Task, Window, div,
    prelude::*, px,
};
use stardust_texts::t;

use super::{
    file_view::findings::{color_of, sign_of},
    settings::{lines, section},
    widgets::*,
};
use crate::{
    history::{Addition, By, Failure, Guideline, History, Offer, State, Trend},
    rules::{Place, Snag},
    theme::*,
};

const WORDS: f32 = 200.;
const SHOWN: usize = 5;
const NAMES: f32 = 200.;

#[derive(Default)]
enum Open {
    #[default]
    Nothing,
    Deleting,
    Accepting(Offer),
    Removing(String),
}

pub struct HistoryView {
    place: Place,
    history: Option<Result<History, Snag>>,
    reading: Option<Task<()>>,
    doing: Option<Task<()>>,
    open: Open,
    refused: Option<Snag>,
    every: bool,
    rejected: bool,
}

type Done = Result<Option<Offer>, Snag>;

fn pair(first: Stateful<Div>, second: Stateful<Div>) -> Div {
    div().flex_none().ml_auto().flex().gap_2().child(first).child(second)
}

fn wide() -> Div {
    div().px_4().py_3().flex().flex_wrap().items_center().gap_3()
}

fn told(text: impl Into<SharedString>) -> Div {
    div().px_4().py_3().child(muted().text_size(SMALL).child(text.into()))
}

fn words(name: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w(px(WORDS))
        .child(div().font_weight(FontWeight::MEDIUM).child(name.into()))
        .child(muted().text_size(SMALL).child(detail.into()))
}

fn both(files: &[String]) -> String {
    match files {
        [rest @ .., last] if !rest.is_empty() => {
            t!(history.and, first = rest.join(", "), last = last)
        }
        _ => files.concat(),
    }
}

fn share(changes: usize, of: usize) -> String {
    match of {
        1 => t!(history.share_one, changes = changes),
        _ => t!(history.share, changes = changes, of = of),
    }
}

fn author(by: &By) -> Div {
    let icon: AnyElement = match by.backend() {
        Some(backend) => logo(backend, 14.),
        None => glyph("question", 14., COLOR_TEXT_MUTED).into_any_element(),
    };
    let name = by.name().unwrap_or_else(|| t!(history.unknown).to_owned());
    let few = by.few.then(|| t!(history.few_of_one));
    let share = share(by.changes, by.of);
    let share = few.map_or(share.clone(), |few| format!("{share} · {few}"));
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(SMALL)
        .child(icon)
        .child(div().w(px(NAMES)).flex_none().truncate().child(name))
        .child(muted().min_w_0().child(share))
}

fn failure(failure: &Failure) -> Div {
    let color = color_of(failure.severity);
    let known = failure.authors.iter().any(|by| by.name().is_some());
    let authors = failure.authors.iter().filter(|_| known);
    div()
        .px_4()
        .py_3()
        .flex()
        .gap_3()
        .child(div().pt(px(2.)).flex_none().child(glyph(sign_of(failure.severity), 16., color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x_3()
                        .child(
                            div().font_weight(FontWeight::MEDIUM).child(failure.name().to_owned()),
                        )
                        .child(muted().text_size(SMALL).child(share(failure.changes, failure.of))),
                )
                .children(authors.map(author)),
        )
}

fn addition(change: &Addition) -> Div {
    let file = change.file.clone();
    let place = match change.creates {
        true => t!(history.creates, file = file),
        false => t!(history.place, file = file, line = change.line),
    };
    let added = COLOR_SEMANTIC_VERIFIED;
    let text = change.adds.lines().map(|line| {
        div()
            .flex()
            .gap_2()
            .child(div().flex_none().text_color(added).child("+"))
            .child(div().flex_1().min_w_0().child(line.to_owned()))
    });
    div().flex().flex_col().gap_1().child(muted().text_size(SMALL).child(place)).child(
        div()
            .px_3()
            .py_2()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .bg(fade(added, 0.08))
            .font_family(mono())
            .text_size(SMALL)
            .children(text),
    )
}

impl HistoryView {
    pub fn new() -> Self {
        Self {
            place: Place::Default,
            history: None,
            reading: None,
            doing: None,
            open: Open::Nothing,
            refused: None,
            every: false,
            rejected: false,
        }
    }

    pub fn enter(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.place != place {
            (self.history, self.place) = (None, place);
            (self.every, self.rejected) = (false, false);
        }
        (self.open, self.refused, self.doing) = (Open::Nothing, None, None);
        let place = self.place.clone();
        let history = cx.background_spawn(async move { History::read(&place) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let history = history.await;
            let _ = this.update(cx, |this, cx| {
                (this.history, this.reading) = (Some(history), None);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn act(&mut self, what: impl FnOnce(&Place) -> Done + Send + 'static, cx: &mut Context<Self>) {
        if self.doing.is_some() || self.reading.is_some() {
            return;
        }
        self.refused = None;
        let place = self.place.clone();
        let done = cx.background_spawn(async move { (what(&place), History::read(&place)) });
        self.doing = Some(cx.spawn(async move |this, cx| {
            let (done, history) = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.history, this.doing) = (Some(history), None);
                (this.open, this.refused) = match done {
                    Ok(offer) => (offer.map_or(Open::Nothing, Open::Accepting), None),
                    Err(snag) => (Open::Nothing, Some(snag)),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show(&mut self, open: Open, cx: &mut Context<Self>) {
        (self.open, self.refused) = (open, None);
        cx.notify();
    }

    fn press(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        look: Look,
        press: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let can = self.doing.is_none();
        button(id, label, look, can).on_click(cx.listener(move |this, _, _, cx| {
            if can {
                press(this, cx);
            }
        }))
    }

    fn close(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        self.press(id, t!(common.cancel), Look::Ghost, |this, cx| this.show(Open::Nothing, cx), cx)
    }

    fn switch(&self, on: bool, cx: &mut Context<Self>) -> Div {
        let options = [(true, t!(stardome.on)), (false, t!(stardome.off))];
        let can = self.doing.is_none();
        div().flex_none().flex().gap_1().children(options.map(|(to, label)| {
            tab(("history", to as usize), label, on == to).aria_selected(on == to).on_click(
                cx.listener(move |this, _, _, cx| {
                    if can && on != to {
                        this.act(move |place| History::turn(place, to).map(|()| None), cx);
                    }
                }),
            )
        }))
    }

    fn deletion(&self, cx: &mut Context<Self>) -> Div {
        let (what, detail) = match self.place {
            Place::Default => (t!(history.delete_all), t!(history.delete_all_note)),
            Place::Project(_) => (t!(history.delete), t!(history.delete_note)),
        };
        if !matches!(self.open, Open::Deleting) {
            let ask = |this: &mut Self, cx: &mut Context<Self>| this.show(Open::Deleting, cx);
            let ask = self.press("ask-delete", t!(history.erase), Look::Soft, ask, cx);
            return wide().child(words(what, detail)).child(ask);
        }
        let sure = match self.place {
            Place::Default => t!(history.sure_all),
            Place::Project(_) => t!(history.sure),
        };
        let red = Look::Solid(COLOR_SEMANTIC_FAULT);
        let erase = |this: &mut Self, cx: &mut Context<Self>| {
            this.act(|place| History::delete(place).map(|()| None), cx)
        };
        wide().child(div().flex_1().min_w(px(WORDS)).text_size(SMALL).child(sure)).child(pair(
            self.close("keep-history", cx),
            self.press("delete-history", t!(history.erase), red, erase, cx),
        ))
    }

    fn kept(&self, history: &History, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(kept) = history.kept.as_ref().filter(|kept| kept.reviewed > 0) else {
            let none = history.on && matches!(self.place, Place::Project(_));
            return none.then(|| told(t!(history.nothing))).into_iter().collect();
        };
        let reviewed = match kept.reviewed {
            1 => t!(history.reviewed_one).to_owned(),
            n => t!(history.reviewed, n = n),
        };
        let few = kept.few.then(|| t!(history.few));
        let none = kept.failures.is_empty().then(|| t!(history.clean));
        let detail = [Some(reviewed.as_str()), none, few].into_iter().flatten();
        let mut all = vec![told(detail.collect::<Vec<_>>().join(" "))];
        let shown = if self.every { kept.failures.len() } else { SHOWN };
        all.extend(kept.failures.iter().take(shown).map(failure));
        if kept.failures.len() > SHOWN {
            let label = match self.every {
                true => t!(history.fewer).to_owned(),
                false => t!(history.more, n = kept.failures.len() - SHOWN),
            };
            let more = tab("every", label, false).on_click(cx.listener(|this, _, _, cx| {
                this.every = !this.every;
                cx.notify();
            }));
            all.push(div().px_2().py_1().flex().child(more));
        }
        all
    }

    fn accepting(&self, offer: &Offer, overridden: bool, cx: &mut Context<Self>) -> Div {
        let accent = Look::Solid(COLOR_ACCENT_CERENKOV);
        let accept = offer.clone();
        let accept = move |this: &mut Self, cx: &mut Context<Self>| {
            let offer = accept.clone();
            this.act(move |place| offer.accept(place), cx);
        };
        let note = match offer.changes.is_empty() {
            true => t!(history.already),
            false => t!(history.will_write),
        };
        let renewed = offer.renewed.then(|| warning(t!(history.renewed)));
        let codex = overridden && offer.touches_shared();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .children(renewed)
            .children(offer.changes.iter().map(addition))
            .child(muted().text_size(SMALL).child(note))
            .children(codex.then(|| warning(t!(history.overridden))))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(self.close("leave-guideline", cx))
                    .child(self.press("accept", t!(history.accept), accent, accept, cx)),
            )
    }

    fn standing(one: &Guideline) -> Option<(Rgba, String)> {
        if one.state != State::Accepted {
            return None;
        }
        Some(match (one.files.is_empty(), one.uncommitted.is_empty()) {
            (true, _) => (COLOR_SEMANTIC_CHECKPOINT, t!(history.not_written).to_owned()),
            (false, false) => {
                let files = both(&one.uncommitted);
                (COLOR_SEMANTIC_CHECKPOINT, t!(history.to_commit, files = files))
            }
            (false, true) => {
                (COLOR_SEMANTIC_VERIFIED, t!(history.written, files = both(&one.files)))
            }
        })
    }

    fn guideline(
        &self,
        ix: usize,
        one: &Guideline,
        overridden: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let standing = Self::standing(one).map(|(color, text)| {
            let text = div().flex_1().min_w_0().child(text);
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(SMALL)
                .child(dot(color).flex_none())
                .child(text)
        });
        let effect = one.effect.as_ref().map(|effect| {
            let color = match effect.trend {
                Trend::Lower => COLOR_SEMANTIC_VERIFIED,
                Trend::Higher => COLOR_SEMANTIC_CHECKPOINT,
                Trend::Unknown => COLOR_TEXT_MUTED,
            };
            div().text_size(SMALL).text_color(color).child(effect.text.clone())
        });
        let about = div()
            .flex_1()
            .min_w(px(WORDS))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(one.text.clone()))
            .child(muted().text_size(SMALL).child(one.reason.clone()))
            .children(standing)
            .children(effect);
        let row = wide().child(about);
        let id = one.id.clone();
        let see = move |this: &mut Self, cx: &mut Context<Self>| {
            let id = id.clone();
            this.act(move |place| Offer::read(place, &id).map(Some), cx);
        };
        let accepting = match &self.open {
            Open::Accepting(offer) if offer.id == one.id => Some(offer),
            _ => None,
        };
        if let Some(offer) = accepting {
            return row.child(self.accepting(offer, overridden, cx));
        }
        let see =
            |label, look, cx: &mut Context<Self>| self.press(("see", ix), label, look, see, cx);
        let id = one.id.clone();
        match one.state {
            State::Suggested => {
                let reject = move |this: &mut Self, cx: &mut Context<Self>| {
                    let id = id.clone();
                    this.act(move |place| History::reject(place, &id).map(|()| None), cx);
                };
                row.child(pair(
                    self.press(("reject", ix), t!(history.reject), Look::Ghost, reject, cx),
                    see(t!(history.see), Look::Soft, cx),
                ))
            }
            State::Rejected => row.child(see(t!(history.see), Look::Soft, cx)),
            State::Accepted if matches!(&self.open, Open::Removing(open) if *open == one.id) => {
                let red = Look::Solid(COLOR_SEMANTIC_FAULT);
                let remove = move |this: &mut Self, cx: &mut Context<Self>| {
                    let id = id.clone();
                    this.act(move |place| History::remove(place, &id).map(|()| None), cx);
                };
                row.child(pair(
                    self.close("keep-guideline", cx),
                    self.press(("remove", ix), t!(stardome.remove), red, remove, cx),
                ))
            }
            State::Accepted => {
                let ask = move |this: &mut Self, cx: &mut Context<Self>| {
                    this.show(Open::Removing(id.clone()), cx)
                };
                let missing = one.files.is_empty();
                row.child(self.press(("ask", ix), t!(stardome.remove), Look::Soft, ask, cx))
                    .children(missing.then(|| see(t!(history.see), Look::Soft, cx)))
            }
        }
    }

    fn guidelines(&self, history: &History, cx: &mut Context<Self>) -> Div {
        let all = history.guidelines.iter().enumerate();
        let (rejected, live): (Vec<_>, Vec<_>) =
            all.partition(|(_, one)| one.state == State::Rejected);
        let mut rows = vec![];
        if live.is_empty() {
            rows.push(told(t!(history.no_guidelines)));
        }
        let overridden = history.overridden;
        rows.extend(live.into_iter().map(|(ix, one)| self.guideline(ix, one, overridden, cx)));
        if !rejected.is_empty() {
            let label = match (self.rejected, rejected.len()) {
                (true, _) => t!(history.hide_rejected).to_owned(),
                (false, 1) => t!(history.one_rejected).to_owned(),
                (false, n) => t!(history.rejected, n = n),
            };
            let toggle = tab("rejected", label, false).on_click(cx.listener(|this, _, _, cx| {
                this.rejected = !this.rejected;
                this.show(Open::Nothing, cx);
            }));
            rows.push(div().px_2().py_1().flex().child(toggle));
            if self.rejected {
                let rejected = rejected.into_iter();
                rows.extend(rejected.map(|(ix, one)| self.guideline(ix, one, overridden, cx)));
            }
        }
        lines(rows)
    }

    fn sections(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let title = t!(history.title);
        let note = t!(history.note);
        let history = match &self.history {
            None => return vec![section(title, note, lines(vec![told(t!(stardome.reading))]))],
            Some(Err(Snag::Older)) => {
                return vec![section(title, note, lines(vec![told(t!(history.older))]))];
            }
            Some(Err(snag)) => {
                let snag = div().p_3().child(fault(&snag.to_string()));
                return vec![section(title, note, lines(vec![snag]))];
            }
            Some(Ok(history)) => history,
        };
        let is_project = matches!(self.place, Place::Project(_));
        let detail =
            if is_project && history.on { t!(history.for_every) } else { t!(history.about) };
        let head =
            wide().child(words(t!(history.remember), detail)).child(self.switch(history.on, cx));
        let refused = self.refused.as_ref().map(|snag| div().p_3().child(fault(&snag.to_string())));
        let broken = history.mistakes.iter().map(|one| div().p_3().child(fault(one)));
        let mut all = vec![head];
        all.extend(refused);
        all.extend(broken);
        all.extend(self.kept(history, cx));
        let has_any = history.kept.is_some() || !history.mistakes.is_empty();
        if has_any || (!is_project && history.any) {
            all.push(self.deletion(cx));
        }
        let mut sections = vec![section(title, note, lines(all))];
        if is_project && (history.on || !history.guidelines.is_empty()) {
            let body = self.guidelines(history, cx);
            sections.push(section(t!(history.guidelines), t!(history.guidelines_note), body));
        }
        sections
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().gap_8().children(self.sections(cx))
    }
}
