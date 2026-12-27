use std::{ops::Range, path::PathBuf};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollStrategy, Stateful, Subscription, UniformListScrollHandle, Window,
    anchored, deferred, div, prelude::*, px, uniform_list,
};
use stardust_core::SessionId;
use stardust_texts::t;

use super::{repo_of, session_in};
use crate::{
    files::Root,
    fuzzy,
    model::{Changes, Model, View},
    theme::*,
    ui::{
        Confirm, Dismiss, SelectDown, SelectUp,
        composer::can_receive,
        context_menu::Closed,
        input::{Changed, TextInput},
        tray::{BringFiles, To},
        widgets::*,
    },
};

const WIDTH: f32 = 360.;
const EDGE: f32 = 8.;
const ROW_H: f32 = 30.;
const MOST: f32 = 7.5;
const FEW: usize = 5;

pub struct Ask {
    pub root: Root,
    pub path: PathBuf,
    pub apart: bool,
    pub at: Point<Pixels>,
}

pub struct AttachMenu {
    model: Entity<Model>,
    ask: Ask,
    query: Entity<TextInput>,
    searches: bool,
    sessions: usize,
    rows: Vec<Option<SessionId>>,
    picked: Option<usize>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    back: Option<FocusHandle>,
    _events: [Subscription; 3],
}

impl EventEmitter<Closed> for AttachMenu {}

fn current(model: &Model, root: &Root, apart: bool) -> Option<SessionId> {
    let own = session_in(model, root).filter(|_| apart).map(|session| session.id);
    own.or(match model.view {
        View::Session(id) => Some(id),
        _ => None,
    })
}

fn offered(model: &Model, root: &Root, apart: bool) -> Vec<SessionId> {
    let repo = repo_of(model, root);
    let here = |id| model.worktree(id).is_some_and(|worktree| worktree.repo == repo);
    let sessions = model.sessions_of(model.project_of(repo));
    let sessions = sessions.filter(|s| here(s.worktree) && can_receive(model, s));
    let mut sessions: Vec<_> = sessions.map(|session| session.id).collect();
    let current = current(model, root, apart);
    sessions.sort_by_key(|id| Some(*id) != current);
    sessions
}

impl AttachMenu {
    pub fn open(model: Entity<Model>, ask: Ask, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let back = window.focused(cx);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            let query = cx.new(|cx| TextInput::new(|| t!(attach.search), 1, cx).bare());
            let events = [
                cx.on_focus_out(&focus, window, |_, _, _, cx| cx.emit(Closed)),
                cx.subscribe(&query, |this: &mut Self, _, _: &Changed, cx| this.search(cx)),
                cx.subscribe(&model, |this, _, changes: &Changes, cx| {
                    if changes.intersects(Changes::SESSIONS | Changes::PROJECTS | Changes::VIEW) {
                        this.list(cx);
                    }
                }),
            ];
            let mut this = Self {
                model,
                ask,
                query,
                searches: false,
                sessions: 0,
                rows: vec![None],
                picked: Some(0),
                scroll: UniformListScrollHandle::new(),
                focus,
                back,
                _events: events,
            };
            this.list(cx);
            this.searches = this.sessions > FEW;
            let focus =
                if this.searches { this.query.focus_handle(cx) } else { this.focus.clone() };
            window.focus(&focus, cx);
            this
        })
    }

    #[cfg(test)]
    pub fn offered(&self, cx: &App) -> Vec<String> {
        let model = self.model.read(cx);
        let sessions = self.rows.iter().flatten().filter_map(|id| model.session(*id));
        sessions.map(|session| session.title.clone()).collect()
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked.and_then(|ix| self.rows.get(ix).copied());
        let model = self.model.read(cx);
        let ids = offered(model, &self.ask.root, self.ask.apart);
        let title = |id: &SessionId| model.session(*id).map_or("", |session| &session.title);
        let hits = fuzzy::filter(self.query.read(cx).text().trim(), ids.iter().map(title));
        self.sessions = ids.len();
        self.rows = [None].into_iter().chain(hits.into_iter().map(|ix| Some(ids[ix]))).collect();
        self.picked = picked.and_then(|picked| self.rows.iter().position(|row| *row == picked));
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.list(cx);
        let first = usize::from(!self.query.read(cx).text().trim().is_empty());
        self.picked = Some(first).filter(|first| *first < self.rows.len());
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let len = self.rows.len() as isize;
        let to = match self.picked {
            Some(at) => (at as isize + by).rem_euclid(len),
            None if by > 0 => 0,
            None => len - 1,
        } as usize;
        self.picked = Some(to);
        if let Some(ix) = to.checked_sub(1) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.back.take() {
            window.focus(&back, cx);
        }
        cx.emit(Closed);
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else { return };
        let to = match row {
            Some(id) => To::Session(*id),
            None => To::New(repo_of(self.model.read(cx), &self.ask.root).to_owned()),
        };
        let bring = BringFiles { to, paths: vec![self.ask.path.clone()] };
        self.close(window, cx);
        window.dispatch_action(Box::new(bring), cx);
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let picked = self.picked == Some(ix);
        let row = div()
            .id(ix)
            .h(px(ROW_H))
            .w_full()
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(RADIUS_BADGE))
            .cursor_pointer()
            .when(picked, |d| d.bg(veil(0.13)))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.picked != Some(ix) {
                    this.picked = Some(ix);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.choose(ix, window, cx)));
        let slot = || div().w(px(14.)).flex_none().flex().justify_center();
        let name = |name: String| div().flex_1().min_w_0().truncate().child(name);
        let model = self.model.read(cx);
        let Some(id) = self.rows[ix] else {
            let label = t!(nav.new_session);
            let icon = glyph("plus", 14., COLOR_TEXT_MUTED);
            return row.aria_label(label).child(slot().child(icon)).child(name(label.into()));
        };
        let Some(session) = model.session(id) else { return row };
        let here = current(model, &self.ask.root, self.ask.apart) == Some(id);
        row.aria_label(session.title.clone())
            .child(slot().child(dot(look(model, session).1)))
            .child(name(session.title.clone()))
            .when(here, |d| d.child(muted().flex_none().text_size(SMALL).child(t!(attach.current))))
            .child(logo(session.engine.backend, 13.))
    }
}

impl Render for AttachMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let found = self.rows.len() - 1;
        let list = uniform_list(
            "sessions",
            found,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|ix| this.row(ix + 1, cx)).collect()
            }),
        );
        let finder = div()
            .flex_none()
            .h(px(32.))
            .mb_1()
            .px_2()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(RADIUS_BADGE))
            .bg(COLOR_SURFACE_VOID)
            .child(glyph("search", 14., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().child(self.query.clone()));
        let height = ROW_H * (self.sessions as f32).min(MOST);
        let sessions = div().flex_none().h(px(height)).map(|d| match found {
            0 => d.child(placeholder(t!(attach.none))),
            _ => d.child(list.track_scroll(&self.scroll).size_full()),
        });
        let line = || div().flex_none().my_1().h(px(1.)).bg(COLOR_BORDER_SUBTLE);
        let menu = menu(WIDTH)
            .key_context("Palette")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if let Some(ix) = this.picked {
                    this.choose(ix, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close(window, cx)))
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.close(window, cx);
                if ev.button == MouseButton::Left {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .font_family(sans())
            .text_color(COLOR_TEXT_PRIMARY)
            .p_1p5()
            .flex()
            .flex_col()
            .child(muted().flex_none().px_2().pb_1().text_size(SMALL).child(t!(attach.to)))
            .child(self.row(0, cx))
            .when(self.sessions > 0, |d| {
                d.child(line()).when(self.searches, |d| d.child(finder)).child(sessions)
            });
        deferred(anchored().position(self.ask.at).snap_to_window_with_margin(px(EDGE)).child(menu))
            .with_priority(1)
    }
}
