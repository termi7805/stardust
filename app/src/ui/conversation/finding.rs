use std::{path::Path, sync::Arc};

use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, FollowMode, ListOffset, Task, Window, div,
    prelude::*, px,
};
use stardust_core::{
    ToolCall, ToolKind,
    run::{Content, Entry, Transcript},
};
use stardust_texts::t;

use super::{Conversation, Place as Shown, TEXT_W, note, pieces};
use crate::{
    text::explain,
    theme::*,
    ui::{
        file_view::{Next, Previous, bar},
        finder::Finder,
        input::{Changed, SelectAll, TextInput},
        select::Place,
        widgets::*,
    },
};

pub struct Finding {
    open: bool,
    query: Entity<TextInput>,
    hits: Vec<Place>,
    looked: u64,
    stale: Option<u64>,
    looking: Option<Task<()>>,
    jump: bool,
    from: Option<FocusHandle>,
}

impl Finding {
    pub fn new(cx: &mut Context<Conversation>) -> Self {
        let query = cx.new(|cx| TextInput::new(|| t!(finding.hint), 1, cx).bare());
        cx.subscribe(&query, |this, _, _: &Changed, cx| this.find(true, cx)).detach();
        Self {
            open: false,
            query,
            hits: vec![],
            looked: 0,
            stale: None,
            looking: None,
            jump: false,
            from: None,
        }
    }
}

impl Conversation {
    pub fn has_text(&self, cx: &App) -> bool {
        self.said(cx).is_some_and(|said| !said.entries.is_empty())
    }

    pub fn show_find(
        &mut self,
        from: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.finding.query.clone();
        let focus = input.focus_handle(cx);
        if !self.finding.open {
            (self.finding.open, self.finding.from) = (true, from);
            self.find(false, cx);
        } else if !focus.is_focused(window) {
            self.finding.from = from;
        }
        window.focus(&focus, cx);
        input.update(cx, |input, cx| input.select_all(&SelectAll, window, cx));
        cx.notify();
    }

    pub fn hide_find(&mut self, cx: &mut Context<Self>) -> Option<Option<FocusHandle>> {
        if !std::mem::take(&mut self.finding.open) {
            return None;
        }
        if let Some(entry) = self.selection.read(cx).sought().map(|place| place.entry) {
            self.remeasure(entry, cx);
            let top = self.list.logical_scroll_top();
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to(top);
        }
        self.find(false, cx);
        Some(self.finding.from.take())
    }

    pub(super) fn forget_find(&mut self, cx: &mut Context<Self>) {
        if self.finding.open {
            (self.finding.open, self.finding.from) = (false, None);
            self.find(false, cx);
        }
    }

    pub(super) fn find(&mut self, jump: bool, cx: &mut Context<Self>) {
        let query = self.finding.query.read(cx).text();
        let finder = Finder::new(query).filter(|_| self.finding.open).map(Arc::new);
        let some = finder.is_some();
        self.selection.update(cx, |selection, _| selection.seek(finder));
        let finding = &mut self.finding;
        (finding.looked, finding.stale, finding.looking) = (0, None, None);
        finding.jump = jump && some;
        if some {
            return self.look(cx);
        }
        finding.hits.clear();
        self.point_at(None, cx);
    }

    pub(super) fn look_again(&mut self, cx: &mut Context<Self>) {
        if self.selection.read(cx).finder().is_none() {
            return;
        }
        let from =
            if matches!(self.place, Some(Shown::Step(..))) { 0 } else { self.finding.looked };
        let from = self.finding.stale.map_or(from, |stale| stale.min(from));
        self.finding.stale = Some(from);
        if self.finding.looking.is_none() {
            self.look(cx);
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(finder) = self.selection.read(cx).finder().cloned() else { return };
        let from = self.finding.stale.take().unwrap_or(self.finding.looked);
        let Some(said) = self.said(cx) else { return };
        let (from, next) = (from.max(said.first), said.next());
        let entries = said.entries.iter().skip((from - said.first) as usize).cloned();
        let entries: Vec<Entry> = entries.collect();
        let root = self.root(cx);
        let found = cx.background_spawn(async move {
            let hits = (from..).zip(&entries);
            let hits = hits.flat_map(|(ix, entry)| hits_in(ix, entry, &finder, root.as_deref()));
            hits.collect::<Vec<_>>()
        });
        self.finding.looking = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| this.found(from, next, found, cx));
        }));
    }

    fn found(&mut self, from: u64, next: u64, found: Vec<Place>, cx: &mut Context<Self>) {
        let first = self.said(cx).map_or(0, |said| said.first);
        let finding = &mut self.finding;
        finding.hits.retain(|hit| hit.entry < from);
        finding.hits.extend(found);
        finding.hits.retain(|hit| hit.entry >= first);
        (finding.looked, finding.looking) = (next.saturating_sub(1), None);
        if std::mem::take(&mut finding.jump) {
            let from = self.selection.read(cx).sought().unwrap_or(Place::start(self.top(cx)));
            let to = nearest(&self.finding.hits, from);
            self.point_at(to, cx);
        }
        if self.finding.stale.is_some() {
            self.look(cx);
        }
        cx.notify();
    }

    fn top(&self, cx: &App) -> u64 {
        let first = self.said(cx).map_or(0, |said| said.first);
        first + self.list.logical_scroll_top().item_ix as u64
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let from = self.selection.read(cx).sought().unwrap_or(Place::start(self.top(cx)));
        if let Some(to) = step(&self.finding.hits, from, by) {
            self.point_at(Some(to), cx);
        }
    }

    fn point_at(&mut self, to: Option<Place>, cx: &mut Context<Self>) {
        let before = self.selection.read(cx).sought();
        let first = self.said(cx).map_or(0, |said| said.first);
        let item = to.map(|to| to.entry.saturating_sub(first) as usize);
        let view = self.list.viewport_bounds();
        let seen = item.and_then(|ix| self.list.bounds_for_item(ix));
        let seen = seen.is_some_and(|item| item.intersects(&view));
        self.selection.update(cx, |selection, _| selection.point_at(to));
        for place in [before, to].into_iter().flatten() {
            self.remeasure(place.entry, cx);
        }
        if let Some(item_ix) = item {
            self.list.set_follow_mode(FollowMode::Normal);
            if !seen {
                self.list.scroll_to(ListOffset { item_ix, offset_in_item: px(0.) });
            }
        }
        cx.notify();
    }

    fn remeasure(&self, entry: u64, cx: &App) {
        let first = self.said(cx).map_or(0, |said| said.first);
        let Some(ix) = entry.checked_sub(first).map(|ix| ix as usize) else { return };
        if ix < self.list.item_count() {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    pub fn tally(&self, cx: &App) -> Option<(usize, Option<usize>)> {
        let hits = &self.finding.hits;
        let at = self.selection.read(cx).sought();
        let at = at.and_then(|at| hits.binary_search(&at).ok());
        self.finding.open.then_some((hits.len(), at))
    }

    pub(super) fn finder_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (n, at) = self.tally(cx)?;
        let finding = &self.finding;
        let empty = finding.query.read(cx).text().is_empty();
        let count = match n {
            0 if empty || finding.looking.is_some() => String::new(),
            n => bar::tally(n, at),
        };
        let missing = (!empty).then(|| self.said(cx).and_then(|said| unseen(said, n == 0)));
        let missing = missing.flatten().map(|text| {
            muted().w_full().max_w(px(TEXT_W)).px_3().pt_1().text_size(SMALL).child(text)
        });
        let close = dismiss("close-find").on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::ui::Dismiss), cx);
        });
        let row = bar::row(finding.query.clone())
            .w_full()
            .max_w(px(TEXT_W))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .child(muted().flex_none().text_size(SMALL).child(count));
        let go = |id, icon, label, by| {
            icon_button(id, icon, label, Look::Ghost, n > 0)
                .on_click(cx.listener(move |this, _, _, cx| this.step(by, cx)))
        };
        let row = row
            .child(go("previous", "chevron-up", t!(viewer.previous), -1))
            .child(go("next", "chevron", t!(viewer.next), 1))
            .child(close);
        let column = div().flex_none().w_full().px_6().pt_1().pb_2().flex().flex_col();
        let column = column.items_center().text_size(TEXT).line_height(LINE);
        Some(column.child(row).children(missing))
    }
}

fn unseen(said: &Transcript, none: bool) -> Option<&'static str> {
    let subagent = |entry: &Entry| matches!(&entry.content, Content::Tool(call) if call.kind == ToolKind::Subagent);
    match said.first > 0 {
        true => Some(t!(finding.forgotten)),
        false => (none && said.entries.iter().any(subagent)).then(|| t!(finding.subagents)),
    }
}

pub fn named(call: &ToolCall) -> &str {
    if call.kind == ToolKind::Other { &call.tool } else { "" }
}

fn texts(entry: &Entry, root: Option<&Path>) -> Vec<String> {
    match &entry.content {
        Content::Person { text, files } => {
            [text].into_iter().chain(files.iter().map(|file| &file.name)).cloned().collect()
        }
        Content::Agent { .. } => pieces(entry, root).into_iter().map(|piece| piece.text).collect(),
        Content::Tool(call) => vec![named(call).to_owned(), call.detail.clone()],
        Content::Note { notice } => vec![note(notice)],
        Content::Problem { failure } => vec![explain(failure)],
    }
}

fn hits_in(ix: u64, entry: &Entry, finder: &Finder, root: Option<&Path>) -> Vec<Place> {
    let texts = texts(entry, root).into_iter().enumerate();
    let hits = texts.flat_map(|(block, text)| {
        let found = finder.find(&text).into_iter();
        found.map(move |range| Place::new(ix, block, range.start))
    });
    hits.collect()
}

fn nearest(hits: &[Place], from: Place) -> Option<Place> {
    let ix = hits.partition_point(|hit| *hit < from);
    hits.get(ix).or(hits.last()).copied()
}

fn step(hits: &[Place], from: Place, by: isize) -> Option<Place> {
    let ix = hits.partition_point(|hit| *hit < from);
    let on = hits.get(ix) == Some(&from);
    let ix = ix as isize + if by > 0 && !on { 0 } else { by };
    let len = hits.len() as isize;
    (len > 0).then(|| hits[ix.rem_euclid(len) as usize])
}

#[cfg(test)]
mod tests {
    use stardust_core::Failure;

    use super::*;

    fn entry(content: Content) -> Entry {
        Entry { id: 1.into(), content }
    }

    fn hits(query: &str, content: Content) -> Vec<Place> {
        hits_in(4, &entry(content), &Finder::new(query).unwrap(), None)
    }

    #[test]
    fn everything_that_is_read_in_a_conversation_is_searched() {
        let at = |block, at| Place::new(4, block, at);
        let agent = Content::Agent { text: "# Uno\n\n- **un**o y uno\n```\nuno\n```".into() };
        assert_eq!(hits("uno", agent), [at(0, 0), at(1, 0), at(1, 6), at(2, 0)]);
        let person = Content::Person { text: "haz uno".into(), files: vec![] };
        assert_eq!(hits("UNO", person), [at(0, 4)]);
        let call = ToolCall { kind: ToolKind::Run, tool: "Bash".into(), ..ToolCall::default() };
        let call = ToolCall { detail: "cargo test uno".into(), ..call };
        assert_eq!(hits("uno", Content::Tool(call.clone())), [at(1, 11)], "aunque salga cortado");
        assert!(hits("bash", Content::Tool(call.clone())).is_empty(), "no se enseña ese nombre");
        let other = ToolCall { kind: ToolKind::Other, ..call };
        assert_eq!(hits("bash", Content::Tool(other)), [at(0, 0)]);
        let problem = Content::Problem { failure: Failure::other("roto") };
        assert_eq!(hits("roto", problem).len(), 1);
    }

    #[test]
    fn results_are_walked_in_a_circle_from_what_is_on_screen() {
        let at = |entry, at| Place::new(entry, 0, at);
        let all = [at(2, 0), at(2, 9), at(7, 3)];
        assert_eq!(nearest(&all, Place::start(3)), Some(at(7, 3)));
        assert_eq!(nearest(&all, Place::start(8)), Some(at(7, 3)), "al final, el último");
        assert_eq!(nearest(&[], Place::start(0)), None);
        assert_eq!(step(&all, at(2, 0), 1), Some(at(2, 9)));
        assert_eq!(step(&all, at(7, 3), 1), Some(at(2, 0)));
        assert_eq!(step(&all, at(2, 0), -1), Some(at(7, 3)));
        assert_eq!(step(&all, at(2, 4), 1), Some(at(2, 9)), "el que estaba ya no está");
        assert_eq!(step(&[], at(2, 4), 1), None);
    }

    #[test]
    fn what_is_not_searched_is_said() {
        let call = ToolCall { kind: ToolKind::Subagent, ..ToolCall::default() };
        let mut said = Transcript::default();
        assert_eq!(unseen(&said, true), None);
        said.entries.push_back(entry(Content::Tool(call)));
        assert_eq!(unseen(&said, false), None);
        assert_eq!(unseen(&said, true), Some(t!(finding.subagents)));
        said.first = 3;
        assert_eq!(unseen(&said, false), Some(t!(finding.forgotten)));
    }
}
