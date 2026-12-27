use std::{cmp::Reverse, collections::HashMap, path::Path, rc::Rc, sync::Arc};

use gpui::{Context, Div, Entity, FontWeight, ScrollStrategy, Stateful, Window, div, prelude::*};
use stardust_texts::t;

use super::{Card, DiffList, What, rows};
use crate::{
    diff::Spot,
    fixes::{level_label as label_of, request},
    review::{Finding, Level, Review},
    scale::{self, Sizes},
    text::clean,
    theme::*,
    ui::{
        Dismiss,
        dismissal::{Dismissal, Ended},
        file_view::findings::{AskAgent, color_of, name_of, sign_of},
        widgets::*,
    },
};

const TOP: usize = 3;
const ABOVE: usize = 2;
const PATH_CHARS: usize = 300;
const WIDE: f32 = 480.;

pub struct Found {
    pub review: Arc<Review>,
    pub in_session: bool,
    pub blocks: bool,
}

pub struct Dismissed;

#[derive(PartialEq)]
struct Key {
    text: usize,
    review: usize,
    width: u32,
    cols: usize,
    all: bool,
    sizes: Sizes,
    form: Option<(usize, usize)>,
}

pub(super) struct Laid {
    key: Key,
    pub(super) cards: Vec<Card>,
    order: Vec<usize>,
    lines: Vec<Option<usize>>,
    marks: HashMap<usize, Level>,
}

fn arranged(findings: &[Finding], lines: &[Option<usize>]) -> Vec<usize> {
    let mut order: Vec<_> = (0..findings.len()).collect();
    order.sort_by_key(|ix| (lines[*ix], Reverse(findings[*ix].level)));
    order
}

fn after(order: &[usize], current: Option<usize>, by: isize) -> Option<usize> {
    let last = order.len().checked_sub(1)?;
    let at = current.and_then(|current| order.iter().position(|ix| *ix == current));
    let next = match at {
        None if by < 0 => last,
        None => 0,
        Some(at) => (at as isize + by).rem_euclid(order.len() as isize) as usize,
    };
    Some(order[next])
}

impl DiffList {
    fn found(&self) -> Option<&Found> {
        self.shown.as_ref()?.findings.as_ref()
    }

    fn finding_at(&self, ix: usize) -> Option<&Finding> {
        self.found()?.review.findings.get(ix)
    }

    pub(super) fn meet_findings(&mut self, old: Option<&Found>, cx: &mut Context<Self>) {
        let now = self.found().map(|found| found.review.clone());
        let same = match (&now, old) {
            (Some(now), Some(old)) => Arc::ptr_eq(now, &old.review),
            (now, old) => now.is_none() && old.is_none(),
        };
        if same {
            return;
        }
        let alike = |now: &Arc<Review>| old.is_some_and(|old| old.review.findings == now.findings);
        if !now.as_ref().is_some_and(alike) {
            (self.current, self.going) = (None, None);
        }
        self.dismissing.take_if(|form| {
            let form = form.read(cx);
            let there = now.iter().flat_map(|review| &review.findings).any(|one| form.is(one));
            !there && !form.is_sending()
        });
    }

    pub(super) fn lay(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((shown, found)) = self.shown.as_ref().zip(self.found()) else {
            self.laid = None;
            return;
        };
        let (review, text) = (found.review.clone(), shown.text.clone());
        let form = self.dismissing.as_ref().and_then(|form| {
            let form = form.read(cx);
            let ix = review.findings.iter().position(|finding| form.is(finding))?;
            Some((ix, self.form_rows(form, window)))
        });
        let key = Key {
            text: Rc::as_ptr(&text) as usize,
            review: Arc::as_ptr(&review) as usize,
            width: self.width.to_bits(),
            cols: text.borrow().len(),
            all: self.all_top,
            sizes: scale::sizes(cx),
            form,
        };
        if self.laid.as_ref().is_some_and(|laid| laid.key == key) {
            return;
        }
        let text = text.borrow();
        let findings = &review.findings;
        let lines = text.find(findings.iter().map(|one| (one.path.as_path(), spot_of(one))));
        let order = arranged(findings, &lines);
        let top = order.iter().take_while(|ix| lines[**ix].is_none()).count();
        let kept = if self.all_top { top } else { top.min(TOP) };
        let apart = self.has_actions_apart();
        let card = |ix: usize| {
            let (finding, line) = (&findings[ix], lines[ix]);
            let more = form.filter(|(at, _)| *at == ix).map_or(0, |(_, lines)| lines);
            let texts = self.high(&finding.text, window) + self.high(&finding.fix, window);
            Card {
                before: line.map_or(0, |line| text.row_of(line + 1)),
                rows: rows(2 + line.is_none() as usize + apart as usize + texts + more),
                what: What::Finding(ix),
            }
        };
        let mut cards: Vec<_> = order[..kept].iter().map(|ix| card(*ix)).collect();
        if top > kept {
            cards.push(Card { before: 0, rows: rows(2), what: What::More(top - kept) });
        }
        cards.extend(order[top..].iter().map(|ix| card(*ix)));
        let mut marks: HashMap<usize, Level> = HashMap::new();
        for (finding, line) in findings.iter().zip(&lines) {
            if let Some(line) = line {
                let level = marks.entry(*line).or_insert(finding.level);
                *level = finding.level.max(*level);
            }
        }
        self.laid = Some(Laid { key, cards, order, lines, marks });
    }

    fn has_actions_apart(&self) -> bool {
        self.width < WIDE && self.found().is_some_and(|found| found.in_session)
    }

    fn form_rows(&self, form: &Dismissal, window: &Window) -> usize {
        if form.is_done() {
            return self.high(t!(findings.dismissed), window) + 1;
        }
        let trouble = form.trouble().map_or(0, |reason| self.high(reason, window) + 3);
        7 + self.high(t!(findings.reason_note), window) + trouble
    }

    pub(super) fn mark_of(&self, line: usize) -> Option<Level> {
        self.laid.as_ref()?.marks.get(&line).copied()
    }

    pub fn place(&self) -> Option<usize> {
        let current = self.current?;
        self.laid.as_ref()?.order.iter().position(|ix| *ix == current)
    }

    pub fn go(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(laid) = &self.laid else { return };
        let Some(next) = after(&laid.order, self.current, by) else { return };
        let line = laid.lines[next];
        self.all_top |= line.is_none() && !laid.cards.iter().any(|card| card.shows(next));
        if let Some(line) = line {
            self.cursor = line;
        }
        (self.current, self.going, self.mark) = (Some(next), Some(next), None);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn arrive(&mut self, cards: &[Card]) {
        let Some(at) = self.going.take() else { return };
        let Some(at) = cards.iter().position(|card| card.shows(at)) else { return };
        let above: usize = cards[..at].iter().map(|card| card.rows).sum();
        let line = match cards[at].before {
            0 => above,
            before => (before + above).saturating_sub(1 + ABOVE),
        };
        self.scroll.scroll_to_item_strict(line, ScrollStrategy::Top);
    }

    fn start_dismissing(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self.dismissing.as_ref().is_some_and(|form| form.read(cx).is_sending());
        let Some((shown, found)) = self.shown.as_ref().zip(self.found()).filter(|_| !busy) else {
            return;
        };
        let Some(finding) = found.review.findings.get(ix) else { return };
        let (Some(root), Some(id)) = (shown.root.clone(), finding.id.clone()) else { return };
        let (place, which) = ((root, found.review.base.clone()), (id, finding.path.clone()));
        let form = cx.new(|cx| Dismissal::new(place, which, window, cx));
        cx.observe(&form, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&form, window, |this, _, ended, window, cx| match ended {
            Ended::Kept => this.stop_dismissing(window, cx),
            Ended::Dismissed => {
                window.focus(&this.focus, cx);
                cx.emit(Dismissed);
            }
        })
        .detach();
        self.dismissing = Some(form);
        (self.current, self.going) = (Some(ix), Some(ix));
        cx.notify();
    }

    fn stop_dismissing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismissing.as_ref().is_some_and(|form| form.read(cx).is_sending()) {
            return;
        }
        self.dismissing = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn more(&self, n: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = if n == 1 { t!(findings.one_top).into() } else { t!(findings.more_top, n = n) };
        let more = button("more-findings", label, Look::Soft, true);
        div().id("more").flex().items_center().child(more.on_click(cx.listener(
            |this, _, _, cx| {
                this.all_top = true;
                cx.notify();
            },
        )))
    }

    pub(super) fn finding(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let base = card().id(("finding", ix));
        let Some(finding) = self.finding_at(ix) else { return base };
        let line = self.laid.as_ref().and_then(|laid| laid.lines[ix]);
        let form = self.dismissing.clone().filter(|form| form.read(cx).is(finding));
        let color = color_of(finding.level);
        let level = label_of(finding.level);
        let blocks = finding.blocks && self.found().is_some_and(|found| found.blocks);
        let level = match blocks {
            true => t!(findings.blocking, level = level),
            false => level.to_owned(),
        };
        let can = self.found().is_some_and(|found| found.in_session);
        let apart = self.has_actions_apart();
        let high = if apart { px(LINE_PX) } else { px(24.) };
        let ask = can.then(|| self.shown.as_ref()?.root.clone()).flatten().map(|root| {
            let ask = AskAgent { root, text: request(std::iter::once(finding)) };
            button(("fix", ix), t!(fixes.ask), Look::Ghost, true)
                .h(high)
                .px_2()
                .text_size(SMALL)
                .aria_label(t!(findings.ask))
                .tooltip(|_, cx| tip_view(t!(findings.ask).into(), cx))
                .on_click(move |_, window, cx| window.dispatch_action(Box::new(ask.clone()), cx))
        });
        let new = (finding.known == Some(false) && can)
            .then(|| badge(t!(fixes.new).to_owned(), COLOR_ACCENT_CERENKOV).text_size(SMALL));
        let dismiss = (can && finding.id.is_some() && form.is_none()).then(|| {
            button(("dismiss", ix), t!(findings.dismiss), Look::Ghost, true)
                .h(high)
                .px_2()
                .text_size(SMALL)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_dismissing(ix, window, cx);
                }))
        });
        let name = div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD);
        let actions = [ask, dismiss].into_iter().flatten();
        let (below, beside): (Vec<_>, Vec<_>) = actions.partition(|_| apart);
        let head = div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .child(glyph(sign_of(finding.level), 16., color))
            .child(name.child(name_of(finding).to_owned()))
            .children(new)
            .child(badge(level, color).text_size(SMALL))
            .children(beside);
        let row = div().h(LINE).flex_none().flex().items_center().ml(px(-8.));
        let place = line.is_none().then(|| {
            let place = muted().flex_none().h(LINE).truncate().text_size(SMALL);
            place.child(place_of(&finding.path, finding.line.or(finding.gone)))
        });
        let body = div()
            .id(("finding-text", ix))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(finding.text.clone())
            .child(muted().child(finding.fix.clone()))
            .children(form.map(|form: Entity<Dismissal>| div().pt_2().child(form)));
        base.border_color(fade(color, if self.current == Some(ix) { 0.9 } else { 0.35 }))
            .px(px(super::CARD_PAD))
            .py_0p5()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_action(cx.listener(
                |this, _: &Dismiss, window, cx| match this.dismissing.is_some() {
                    true => this.stop_dismissing(window, cx),
                    false => cx.propagate(),
                },
            ))
            .child(head)
            .when(apart, |card| card.child(row.children(below)))
            .children(place)
            .child(body)
    }
}

impl Card {
    fn shows(&self, ix: usize) -> bool {
        matches!(self.what, What::Finding(own) if own == ix)
    }
}

fn spot_of(finding: &Finding) -> Option<Spot> {
    finding.line.map(Spot::Now).or(finding.gone.map(Spot::Gone))
}

fn place_of(path: &Path, line: Option<usize>) -> String {
    let path = clean(&path.to_string_lossy(), PATH_CHARS);
    match line {
        Some(line) => t!(findings.elsewhere, path = path, line = line),
        None => format!("{path} · {}", t!(findings.whole_file)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(level: Level) -> Finding {
        Finding {
            id: None,
            path: "a".into(),
            line: None,
            gone: None,
            columns: None,
            level,
            blocks: false,
            name: None,
            known: None,
            text: String::new(),
            fix: String::new(),
        }
    }

    #[test]
    fn those_without_a_line_go_first_and_the_rest_follow_the_changes() {
        let findings = [Level::Low, Level::Low, Level::High, Level::Medium, Level::High];
        let findings = findings.map(finding);
        let lines = [Some(9), None, Some(9), None, Some(2)];
        assert_eq!(arranged(&findings, &lines), [3, 1, 4, 2, 0]);
    }

    #[test]
    fn going_through_them_never_stops() {
        let order = [3, 1, 4];
        assert_eq!(after(&order, None, 1), Some(3));
        assert_eq!(after(&order, None, -1), Some(4));
        assert_eq!(after(&order, Some(4), 1), Some(3));
        assert_eq!(after(&order, Some(3), -1), Some(4));
        assert_eq!(after(&order, Some(7), 1), Some(3), "ya no está");
        assert_eq!(after(&[], Some(3), 1), None);
    }
}
