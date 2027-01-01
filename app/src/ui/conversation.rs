mod finding;

use std::{collections::HashSet, path::Path, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, FollowMode, HighlightStyle,
    ListAlignment, ListOffset, ListState, Pixels, Rgba, Stateful, StyledText, Window, canvas, div,
    image_cache, list, prelude::*, retain_all,
};
use stardust_core::{
    Failure, Node, NodeKind, NodeStatus, Notice, SessionId, ToolCall, ToolEnd, ToolKind,
    run::{Content, Entry, Id, Outcome, Transcript, Turn, TurnEnd},
};
use stardust_review::pending_lines;
use stardust_texts::t;

use self::finding::{Finding, named};
use super::{
    accounts, act,
    finder::Finder,
    input::Copy,
    markdown::{self, Block, draw},
    modes,
    select::{self, Join, Piece, Pieces, Selection, aim, copied, found_color, surface},
    tray, watch,
    widgets::*,
};
use crate::{
    files::Root,
    model::{Changes, Inside, Model, NodeKey, Open, View, github_url, no_sandbox},
    scale::{Part, keep},
    talk::Talk,
    text::{self, LINE_CHARS, Live, clean, told},
    theme::*,
};

pub const TEXT_W: f32 = 760.;

#[derive(Clone, PartialEq)]
pub enum Place {
    Session(SessionId, Vec<Id>),
    Step(NodeKey, u32),
    External(u32, Id, u32),
}

pub struct Conversation {
    model: Entity<Model>,
    list: ListState,
    selection: Entity<Selection>,
    place: Option<Place>,
    seen: (u64, usize),
    left: Vec<Option<(u64, Pixels)>>,
    step: Rc<Transcript>,
    asked: HashSet<Id>,
    finding: Finding,
}

struct Marks {
    finder: Option<Arc<Finder>>,
    sought: Option<select::Place>,
    asked: Option<(Entity<Conversation>, bool)>,
}

impl Conversation {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::SESSIONS | Changes::TALK | Changes::STATUS | Changes::VIEW;
        watch(&model, mask, cx);
        let list = keep(ListState::new(0, ListAlignment::Top, px(400.)), Part::Interface, cx);
        list.set_follow_mode(FollowMode::Tail);
        let selection = cx.new(|cx| Selection::new(list.clone(), cx));
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        let (step, asked) = (Rc::default(), HashSet::new());
        let finding = Finding::new(cx);
        Self {
            model,
            list,
            selection,
            place: None,
            seen: (0, 0),
            left: vec![],
            step,
            asked,
            finding,
        }
    }

    pub fn sync(&mut self, cx: &mut Context<Self>) -> bool {
        let model = self.model.clone();
        let model = model.read(cx);
        let moved = match model.view {
            View::Session(_) => self.sync_session(model),
            View::Workflow => self.sync_step(model),
            View::External(_) => self.sync_external(model),
            _ => return false,
        };
        if moved {
            self.selection.update(cx, |selection, cx| selection.clear(cx));
            self.forget_find(cx);
        } else {
            self.look_again(cx);
        }
        cx.notify();
        moved
    }

    fn sync_session(&mut self, model: &Model) -> bool {
        let Some(open) = &model.open else { return false };
        let inside = open.inside.iter().map(|inside| inside.id.clone()).collect();
        self.sync_talk(Place::Session(open.id, inside), open.talk())
    }

    fn sync_external(&mut self, model: &Model) -> bool {
        let Some(outside) = model.outside() else {
            return self.place.take().is_some();
        };
        let place = Place::External(outside.run, outside.step.clone(), outside.attempt);
        self.sync_talk(place, outside.talk.as_ref().map(Talk::said))
    }

    fn sync_talk(&mut self, place: Place, talk: Option<&Transcript>) -> bool {
        let now = talk.map_or((0, 0), |talk| (talk.first, talk.entries.len()));
        let (forgotten, len) = std::mem::replace(&mut self.seen, now);
        let old = self.place.replace(place.clone());
        let moved = old.as_ref() != Some(&place);
        if !moved && now.1 > 0 && len > 0 {
            let gone = ((now.0 - forgotten.min(now.0)) as usize).min(len);
            self.list.splice(0..gone, 0);
            let left = len - gone;
            self.list.splice(left..left, now.1.saturating_sub(left));
            self.list.remeasure_items(left.saturating_sub(1)..now.1);
            return false;
        }
        let left = old.filter(|_| moved).and_then(|old| self.leave(&old, forgotten, &place));
        self.list.reset(now.1);
        self.list.set_follow_mode(FollowMode::Tail);
        if let Some((entry, offset_in_item)) = left {
            let item_ix = entry.saturating_sub(now.0) as usize;
            self.list.scroll_to(ListOffset { item_ix, offset_in_item });
        }
        moved
    }

    fn sync_step(&mut self, model: &Model) -> bool {
        let Some((job, node)) = model.selection() else { return false };
        let place = Place::Step((job.id, node.spec.id.clone()), node.attempt);
        if self.place.as_ref() != Some(&place) {
            self.asked.clear();
        }
        let now = Rc::new(step_talk(node, model.tools(), &self.asked));
        let old = std::mem::replace(&mut self.step, now.clone());
        if self.place.as_ref() != Some(&place) {
            self.place = Some(place);
            self.left.clear();
            self.list.reset(now.entries.len());
            self.list.set_follow_mode(FollowMode::Tail);
            return true;
        }
        let mut old: Vec<&Entry> = old.entries.iter().collect();
        let same = |old: &[&Entry]| {
            old.iter().zip(&now.entries).take_while(|(old, new)| old.id == new.id).count()
        };
        let start = same(&old);
        let next = now.entries.get(start).map(|entry| &entry.id);
        let gone = old[start..].iter().position(|entry| Some(&entry.id) == next).unwrap_or(0);
        old.drain(start..start + gone);
        self.list.splice(start..start + gone, 0);
        let kept = same(&old);
        self.list.splice(kept..old.len(), now.entries.len() - kept);
        self.list.remeasure_items(0..now.entries.len());
        false
    }

    fn leave(&mut self, old: &Place, forgotten: u64, now: &Place) -> Option<(u64, Pixels)> {
        let (Place::Session(session, inside), Place::Session(shown, deeper)) = (old, now) else {
            self.left.clear();
            return None;
        };
        if session != shown {
            self.left.clear();
            return None;
        }
        if inside.len() < deeper.len() {
            let top = self.list.logical_scroll_top();
            let here = (forgotten + top.item_ix as u64, top.offset_in_item);
            self.left.resize(inside.len(), None);
            self.left.push((!self.list.is_following_tail()).then_some(here));
            return None;
        }
        let left = self.left.get(deeper.len()).copied().flatten();
        self.left.truncate(deeper.len());
        left
    }

    fn toggle_asked(&mut self, step: Id, cx: &mut Context<Self>) {
        if !self.asked.remove(&step) {
            self.asked.insert(step);
        }
        self.list.set_follow_mode(FollowMode::Normal);
        self.sync(cx);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    pub fn follow_end(&self) {
        self.list.set_follow_mode(FollowMode::Tail);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.selection.read(cx).focus().clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn said<'a>(&'a self, cx: &'a App) -> Option<&'a Transcript> {
        match self.place.as_ref()? {
            Place::Session(..) => self.model.read(cx).open.as_ref().and_then(Open::talk),
            Place::Step(..) => Some(&self.step),
            Place::External(..) => self.model.read(cx).outside()?.talk.as_ref().map(Talk::said),
        }
    }

    fn root(&self, cx: &App) -> Option<std::path::PathBuf> {
        let model = self.model.read(cx);
        match self.place.as_ref()? {
            Place::Session(id, _) => {
                let worktree = model.session(*id).and_then(|s| model.worktree(s.worktree));
                worktree.map(|worktree| worktree.path.clone())
            }
            Place::Step(..) => model.phase_folder(),
            Place::External(..) => None,
        }
    }

    fn copy_selection(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let (root, range) = (self.root(cx), self.selection.read(cx).range());
        let (Some(said), Some(range)) = (self.said(cx), range) else {
            return cx.propagate();
        };
        let entries = (said.first..)
            .zip(&said.entries)
            .skip_while(|(ix, _)| *ix < range.start.entry)
            .take_while(|(ix, _)| *ix <= range.end.entry)
            .map(|(ix, entry)| (ix, pieces(entry, root.as_deref())));
        let text = copied(&range, entries);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn above(&self, inside: &Inside, ended: Option<bool>, deep: bool) -> Div {
        let (icon, color) = subagent_look(ended);
        let label = if deep { t!(subagent.back_inside) } else { t!(subagent.back) };
        let model = self.model.clone();
        let bar = div()
            .w_full()
            .max_w(px(TEXT_W))
            .h(px(40.))
            .pl_1()
            .pr_3p5()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(RADIUS_NODE_CARD))
            .bg(COLOR_SURFACE_PANEL)
            .text_size(TEXT)
            .child(icon_button("leave-subagent", "back", label, Look::Ghost, true).on_click(
                move |_, _, cx| {
                    act(&model, cx, Model::leave_subagent);
                },
            ))
            .child(glyph(icon, 15., color))
            .child(div().flex_none().child(t!(tool.subagent)))
            .child(
                muted()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(inside.detail.clone()),
            )
            .when(ended.is_none(), |d| d.child(working()))
            .child(keys("Esc"));
        div().flex_none().w_full().flex().justify_center().px_6().pt_1().pb_2().child(bar)
    }

    fn row(&self, ix: usize, this: &Entity<Self>, root: Option<&Path>, cx: &App) -> AnyElement {
        let Some(said) = self.said(cx) else { return div().into_any_element() };
        let step = |ix: Option<usize>| {
            let entry = ix.and_then(|ix| said.entries.get(ix));
            matches!(entry.map(|e| &e.content), Some(Content::Tool(_)))
        };
        let Some(shown) = said.entries.get(ix) else { return div().into_any_element() };
        let is_step = step(Some(ix));
        let (before, after) = (step(ix.checked_sub(1)), step(Some(ix + 1)));
        let end = said.turn_ending_at(ix).and_then(|turn| {
            let spoken = said.said_in(turn).next().is_some();
            turn_end(turn, spoken.then(|| copy_reply(this, turn.first)))
        });
        let mut pieces = Pieces::new(self.selection.clone(), said.first + ix as u64);
        let model = matches!(self.place, Some(Place::Session(..))).then_some(&self.model);
        let selection = self.selection.read(cx);
        let sought = selection.sought().filter(|place| place.entry == said.first + ix as u64);
        let asked = match &shown.content {
            Content::Tool(call) if !call.asked.is_empty() => {
                Some((this.clone(), self.asked.contains(&shown.id)))
            }
            _ => None,
        };
        let asked = asked.filter(|_| matches!(self.place, Some(Place::Step(..))));
        let marks = Marks { finder: selection.finder().cloned(), sought, asked };
        let whole = sought.is_some_and(|place| match shown.content {
            Content::Person { .. } => place.is_after(0),
            Content::Agent { .. } => false,
            Content::Tool(_) | Content::Note { .. } | Content::Problem { .. } => true,
        });
        let near = whole.then(|| {
            let selection = self.selection.clone();
            let mark = canvas(|_, _, _| (), move |bounds, _, _, cx| aim(&selection, bounds, cx));
            mark.absolute().size_full()
        });
        let lit = whole && !is_step;
        let joins = (is_step && before, is_step && after);
        let body = entry(model, shown, joins, &mut pieces, root, &marks);
        let shown = div().relative().w_full().when(lit, |d| d.bg(found_color(true)));
        shown.children(near).child(body).children(end).into_any_element()
    }

    fn blank(&self, cx: &App) -> Option<String> {
        let model = self.model.read(cx);
        if let Some(Place::Step(key, _)) = &self.place {
            let node = model.node(key).filter(|_| self.step.entries.is_empty())?;
            return node.questions.is_empty().then(|| match (node.status, &node.spec.kind) {
                (NodeStatus::Queued, _) => t!(job_view.not_started).into(),
                (NodeStatus::Running, NodeKind::Agent { .. }) => t!(job_view.no_tools_yet).into(),
                (NodeStatus::Checkpoint, _) => t!(job_view.decide_delivery).into(),
                _ if node.skipped => t!(job_view.skipped).into(),
                _ => t!(job_view.no_summary).into(),
            });
        }
        if let Some(Place::External(..)) = &self.place {
            return match model.outside()?.talk.as_ref().map(|talk| talk.said().entries.is_empty()) {
                None => Some(t!(session.reading).to_owned()),
                Some(true) => Some(t!(external.silent).to_owned()),
                Some(false) => None,
            };
        }
        let (session, open) = model.open_one()?;
        let inside = open.inside.last()?;
        match inside.conversation.as_ref().map(|c| c.said().entries.is_empty()) {
            None => Some(t!(session.reading).to_owned()),
            Some(false) => None,
            Some(true) if !inside.offered => {
                Some(t!(subagent.not_offered, agent = session.engine.backend.label()))
            }
            Some(true) if open.ended().is_none() => Some(t!(subagent.silent).to_owned()),
            Some(true) => Some(t!(subagent.not_kept).to_owned()),
        }
    }
}

impl Render for Conversation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, root) = (cx.entity(), self.root(cx));
        let rows = list(self.list.clone(), move |ix, _: &mut Window, cx: &mut App| {
            this.read(cx).row(ix, &this, root.as_deref(), cx)
        });
        let rows = surface(&self.selection, rows.size_full(), cx);
        let blank = self.blank(cx);
        let blank = blank.map(|text| div().absolute().inset_0().child(placeholder(text)));
        let open = self.model.read(cx).open.as_ref();
        let above = open.and_then(|open| {
            let inside = open.inside.last()?;
            Some(self.above(inside, open.ended(), open.inside.len() > 1))
        });
        let finder = self.finder_bar(cx);
        let cache = match &self.place {
            Some(Place::Session(id, _)) => ("talk", u64::from(id.0)),
            Some(Place::External(id, ..)) => ("external-talk", u64::from(*id)),
            _ => ("step-talk", 0),
        };
        image_cache(retain_all(cache)).size_full().child(
            div()
                .key_context("Talk")
                .on_action(cx.listener(Self::copy_selection))
                .size_full()
                .flex()
                .flex_col()
                .text_size(TITLE)
                .line_height(px(22.))
                .children(above)
                .children(finder)
                .child(rows.children(blank).flex_1().min_h_0()),
        )
    }
}

pub fn step_talk(node: &Node, calls: Option<&Transcript>, asked: &HashSet<Id>) -> Transcript {
    let id = |name: &str, ix: usize| Id::try_from(format!("{name}-{ix}")).expect("es corto");
    let mut entries = vec![];
    for (ix, text) in node.directives.iter().enumerate() {
        let said = Content::Person { text: text.clone(), files: vec![] };
        entries.push(Entry { id: id("directive", ix), content: said });
    }
    let started = node.started_at.filter(|_| node.status != NodeStatus::Queued && !node.skipped);
    let told = calls.is_some_and(|calls| !calls.entries.is_empty());
    if let (NodeKind::Command { run, .. }, Some(from), false) = (&node.spec.kind, started, told) {
        let failed = node.status == NodeStatus::Failed;
        let call = ToolCall {
            kind: ToolKind::Run,
            tool: String::new(),
            detail: text::first_line(run),
            started_at: Some(from),
            ended: node.ended_at.map(|at| ToolEnd::new(Some(at), failed)),
            ..ToolCall::default()
        };
        entries.push(Entry { id: id("command", 0), content: Content::Tool(call) });
    }
    for entry in calls.into_iter().flat_map(|calls| &calls.entries) {
        entries.push(entry.clone());
        if let Content::Tool(call) = &entry.content
            && asked.contains(&entry.id)
            && let Ok(id) = Id::try_from(format!("asked-{}", entry.id))
        {
            let content = Content::Person { text: text::reveal(&call.asked), files: vec![] };
            entries.push(Entry { id, content });
        }
    }
    let mut say = |name, text: String| {
        let content = Content::Agent { text };
        entries.push(Entry { id: id(name, 0), content });
    };
    if !node.summary.is_empty() {
        say("summary", node.summary.clone());
    }
    if let Some(verdict) = node.verdict.as_ref().filter(|_| !node.skipped) {
        let list: Vec<_> = pending_lines(verdict).iter().map(|one| format!("- {one}")).collect();
        match (verdict.count(), &verdict.trouble) {
            (0, Some(_)) => {}
            (0, None) => say("pending", t!(security.clean).into()),
            (n, _) => {
                let title = t!(security.pending, n = n);
                say("pending", format!("{title}\n\n{}", list.join("\n")));
            }
        }
        if let Some(failure) = &verdict.trouble {
            let content = Content::Problem { failure: failure.clone() };
            entries.push(Entry { id: id("trouble", 0), content });
        }
    }
    let broken = |error: &&Failure| node.questions.is_empty() && !error.is_stop();
    if let Some(failure) = node.error.as_ref().filter(broken) {
        let content = Content::Problem { failure: failure.clone() };
        entries.push(Entry { id: id("problem", 0), content });
    }
    let ended = node.ended_at.zip(node.outcome().filter(|_| node.questions.is_empty()));
    let turn = started.map(|started_at| Turn {
        number: 1,
        first: 0,
        started_at,
        ended: ended.map(|(at, outcome)| TurnEnd { at, outcome, cost_usd: None }),
    });
    Transcript {
        turns: turn.into_iter().collect(),
        entries: entries.into(),
        ..Transcript::default()
    }
}

fn turn_end(turn: &Turn, copy: Option<Stateful<Div>>) -> Option<Div> {
    let end = turn.ended.as_ref()?;
    let (icon, label, color) = match end.outcome {
        Outcome::Stopped => ("stop", t!(turn.stopped), COLOR_SYNTAX_COMMENT),
        Outcome::Failed => ("alert", t!(turn.failed), COLOR_SEMANTIC_FAULT),
        Outcome::Limit => ("alert", t!(turn.limit), COLOR_SEMANTIC_CHECKPOINT),
        Outcome::Done | Outcome::Skipped => ("check", t!(turn.done), COLOR_SEMANTIC_VERIFIED),
    };
    let took = text::duration(end.at.saturating_sub(turn.started_at));
    let line = muted()
        .w_full()
        .max_w(px(TEXT_W))
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(SMALL)
        .child(glyph(icon, 13., color))
        .child(format!("{label} · {took}"))
        .children(copy);
    Some(div().w_full().flex().justify_center().px_6().pt_1().pb_4().child(line))
}

fn copy_reply(this: &Entity<Conversation>, first: u64) -> Stateful<Div> {
    let this = this.clone();
    div()
        .id(("copy-reply", first))
        .tab_index(0)
        .aria_label(t!(turn.copy_reply))
        .ml_2()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(RADIUS_BADGE))
        .cursor_pointer()
        .hover(|s| s.text_color(COLOR_TEXT_PRIMARY))
        .focus_visible(|s| s.text_color(COLOR_TEXT_PRIMARY))
        .child(glyph("copy", 13., COLOR_TEXT_MUTED))
        .child(t!(turn.copy_reply))
        .on_click(move |_, _, cx| {
            let said = this.read(cx).said(cx);
            let Some(reply) = said.and_then(|said| said.reply(first)) else { return };
            cx.write_to_clipboard(ClipboardItem::new_string(reply));
            let model = this.read(cx).model.clone();
            act(&model, cx, |m| m.inform(Live::new(|| t!(turn.reply_copied).to_owned())));
        })
}

fn pieces(entry: &Entry, root: Option<&Path>) -> Vec<Piece> {
    match &entry.content {
        Content::Person { text, .. } => {
            vec![Piece { lead: String::new(), text: text.clone(), join: Join::Line }]
        }
        Content::Agent { text } => {
            markdown::said(text, root).into_iter().flat_map(Block::into_pieces).collect()
        }
        Content::Tool(_) | Content::Note { .. } | Content::Problem { .. } => vec![],
    }
}

fn entry(
    model: Option<&Entity<Model>>,
    entry: &Entry,
    (follows_step, precedes_step): (bool, bool),
    pieces: &mut Pieces,
    root: Option<&Path>,
    marks: &Marks,
) -> AnyElement {
    let body = div().w_full().max_w(px(TEXT_W)).flex().flex_col().gap_2();
    let body = match &entry.content {
        Content::Person { text, files } => body
            .items_end()
            .when(!files.is_empty(), |d| d.child(tray::sent(files, pieces.entry())))
            .when(!text.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(600.))
                        .px_4()
                        .py_2p5()
                        .rounded(px(RADIUS_MATRIX_CARD))
                        .bg(COLOR_SURFACE_ELEVATED)
                        .child(pieces.add(text.clone(), vec![])),
                )
            }),
        Content::Agent { text } => {
            let whole = root.map(Root::new);
            let blocks = markdown::said(text, root);
            body.children(blocks.iter().map(|block| draw(block, pieces, whole.as_ref())))
        }
        Content::Tool(call) => {
            let ToolCall { kind, tool, detail, .. } = call;
            let failed = call.failed();
            let subagent = *kind == ToolKind::Subagent;
            let (name, color) = match failed {
                _ if call.stopped() => ("stop", COLOR_SYNTAX_COMMENT),
                ended if subagent => subagent_look(ended),
                None => (tool_icon(*kind), COLOR_ACCENT_CERENKOV),
                Some(false) => (tool_icon(*kind), COLOR_SYNTAX_COMMENT),
                Some(true) => ("alert", COLOR_SEMANTIC_FAULT),
            };
            let round = px(RADIUS_NODE_CARD);
            let unfolded = marks.sought.is_some();
            let sign = glyph(name, 15., color);
            let verb = match named(call) {
                "" => verb(*kind, tool).to_owned().into_any_element(),
                name => marks.show(0, name).into_any_element(),
            };
            let inside = model.filter(|_| subagent).cloned().map(|model| (model, entry.id.clone()));
            body.child(
                div()
                    .id(("step", pieces.entry()))
                    .when_some(inside.clone(), |d, (model, id)| {
                        d.tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .focus_visible(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .on_click(move |_, _, cx| act(&model, cx, |m| m.go_inside(id.clone())))
                    })
                    .when_some(marks.asked.clone(), |d, (this, _)| {
                        let id = entry.id.clone();
                        d.tab_index(0)
                            .aria_label(t!(security.asked))
                            .cursor_pointer()
                            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .focus_visible(|s| s.bg(COLOR_SURFACE_ELEVATED))
                            .tooltip(|_, cx| tip_view(t!(security.asked).into(), cx))
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| this.toggle_asked(id.clone(), cx))
                            })
                    })
                    .px_3p5()
                    .py_1()
                    .when(!follows_step, |d| d.pt_2p5().rounded_t(round))
                    .when(!precedes_step, |d| d.pb_2p5().rounded_b(round))
                    .bg(COLOR_SURFACE_PANEL)
                    .flex()
                    .map(|d| if unfolded { d.items_start() } else { d.items_center() })
                    .gap_2p5()
                    .text_size(TEXT)
                    .child(div().flex_none().when(unfolded, |d| d.pt(px(3.))).child(sign))
                    .child(div().flex_none().child(verb))
                    .child(
                        muted()
                            .flex_1()
                            .min_w_0()
                            .when(!unfolded, |d| d.truncate())
                            .font_family(mono())
                            .text_size(SMALL)
                            .child(marks.show(1, detail)),
                    )
                    .when(failed.is_none() && subagent, |d| d.child(working()))
                    .when_some(marks.asked.as_ref(), |d, (_, open)| {
                        let icon = if *open { "chevron" } else { "chevron-right" };
                        d.child(glyph(icon, 13., COLOR_SYNTAX_COMMENT))
                    })
                    .when(inside.is_some(), |d| {
                        d.child(glyph("chevron-right", 13., COLOR_SYNTAX_COMMENT))
                    }),
            )
        }
        Content::Note { notice } => {
            let text = note(notice);
            let url = text.rsplit(' ').next().filter(|url| github_url(url)).map(str::to_owned);
            body.child(match url {
                None => muted().child(text.clone()).into_any_element(),
                Some(url) => button("open-pr", text.clone(), Look::Soft, true)
                    .self_start()
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
            })
        }
        Content::Problem { failure } if failure.is_sandbox_error() && !no_sandbox(failure) => {
            body.child(modes::jailed(failure))
        }
        Content::Problem { failure } => body.child(accounts::failed(failure)),
    };
    let row = div().w_full().flex().justify_center().px_6();
    row.when(!follows_step, |d| d.pt_2())
        .when(!precedes_step, |d| d.pb_2())
        .child(body)
        .into_any_element()
}

impl Marks {
    fn show(&self, block: usize, text: &str) -> StyledText {
        let found = self.finder.as_ref().map_or(vec![], |finder| finder.find(text));
        let styles = found.into_iter().map(|range| {
            let own = self.sought.is_some_and(|place| place.is(block, range.start));
            let background_color = Some(found_color(own).into());
            (range, HighlightStyle { background_color, ..HighlightStyle::default() })
        });
        StyledText::new(text.to_owned()).with_highlights(styles)
    }
}

fn note(notice: &Notice) -> String {
    match notice {
        Notice::Merged { base, .. } => clean(&t!(session.merged_into, branch = base), LINE_CHARS),
        Notice::PullRequest { url } => {
            clean(&t!(session.opened_pull_request, url = url), LINE_CHARS)
        }
        other => told(other),
    }
}

fn subagent_look(ended: Option<bool>) -> (&'static str, Rgba) {
    match ended {
        None => ("running", COLOR_ACCENT_CERENKOV),
        Some(false) => ("check", COLOR_SEMANTIC_VERIFIED),
        Some(true) => ("alert", COLOR_SEMANTIC_FAULT),
    }
}

fn working() -> Div {
    div()
        .flex_none()
        .text_size(SMALL)
        .text_color(COLOR_ACCENT_CERENKOV)
        .child(t!(tool.subagent_working))
}

fn verb(kind: ToolKind, tool: &str) -> &str {
    match kind {
        ToolKind::Read => t!(tool.read),
        ToolKind::Edit => t!(tool.edit),
        ToolKind::Write => t!(tool.write),
        ToolKind::Run => t!(tool.run),
        ToolKind::Search => t!(tool.search),
        ToolKind::Fetch => t!(tool.fetch),
        ToolKind::Subagent => t!(tool.subagent),
        ToolKind::Other => tool,
    }
}

fn tool_icon(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "file",
        ToolKind::Edit | ToolKind::Write => "edit",
        ToolKind::Run => "terminal",
        ToolKind::Search => "search",
        ToolKind::Fetch => "globe",
        ToolKind::Subagent | ToolKind::Other => "tool",
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{Job, JobId, JobSpec, Problem, Workflow};

    use super::*;

    #[test]
    fn a_step_tells_its_instructions_tools_result_and_problem_in_order() {
        let spec = JobSpec {
            name: "x".into(),
            repo: crate::model::tests::REPO.into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: Default::default(),
            permission_mode: None,
            workflow: Workflow::standard("a", "b", &Default::default()),
        };
        let mut job = Job::new(JobId(1), spec, 0).unwrap();
        let first = job.nodes[0].spec.id.clone();
        assert!(step_talk(&job.nodes[0], None, &HashSet::new()).entries.is_empty());
        let attempt = job.start(&first, 5).unwrap();
        let node = job.running_mut(&first, attempt).unwrap();
        node.directives.push("con cuidado".into());
        node.begin("a".into(), ToolCall { tool: "Read".into(), ..ToolCall::default() });
        node.summary = "Medio hecho".into();
        let tools = node.transcript();
        assert!(step_talk(&job.nodes[0], Some(&tools), &HashSet::new()).is_working());
        let kinds = |job: &Job| {
            let talk = step_talk(&job.nodes[0], Some(&tools), &HashSet::new());
            let kind = |entry: &Entry| match &entry.content {
                Content::Person { .. } => "persona",
                Content::Tool(_) => "herramienta",
                Content::Agent { .. } => "agente",
                Content::Problem { .. } => "problema",
                Content::Note { .. } => "nota",
            };
            let ended = talk.turns[0].ended.map(|end| end.outcome);
            (talk.entries.iter().map(kind).collect::<Vec<_>>(), ended)
        };
        let mut told = tools.clone();
        if let Content::Tool(call) = &mut told.entries[0].content {
            call.asked = "arregla esto".into();
        }
        let opened = HashSet::from([told.entries[0].id.clone()]);
        let talk = step_talk(&job.nodes[0], Some(&told), &opened);
        let asked = Content::Person { text: "arregla esto".into(), files: vec![] };
        assert_eq!(talk.entries[2].content, asked, "justo debajo de la corrección");
        let mut stopped = job.clone();
        stopped.fail(&first, attempt, Problem::Stopped.into(), 9).unwrap();
        let said = vec!["persona", "herramienta", "agente"];
        assert_eq!(kinds(&stopped), (said.clone(), Some(Outcome::Stopped)));
        let mut asks = job.clone();
        asks.ask(&first, attempt, vec!["¿A?".into(), "¿B?".into()], 9).unwrap();
        assert_eq!(kinds(&asks), (said.clone(), None));
        job.fail(&first, attempt, Failure::other("roto"), 9).unwrap();
        assert_eq!(kinds(&job), ([&said[..], &["problema"]].concat(), Some(Outcome::Failed)));
    }
}
