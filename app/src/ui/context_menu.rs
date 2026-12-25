use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, KeyBinding, MouseButton, MouseDownEvent,
    Pixels, Point, Subscription, Window, actions, anchored, deferred, div, prelude::*, px,
};

use super::{
    Confirm, Dismiss, SelectDown, SelectUp,
    explorer::{First, Last},
    widgets::*,
};
use crate::theme::*;

const WIDTH: f32 = 320.;
const EDGE: f32 = 8.;
const ROW_H: f32 = 28.;

actions!(context_menu, [OpenMenu]);

pub fn init(cx: &mut App) {
    let menu = Some("ContextMenu");
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, menu),
        KeyBinding::new("down", SelectDown, menu),
        KeyBinding::new("home", First, menu),
        KeyBinding::new("end", Last, menu),
        KeyBinding::new("enter", Confirm, menu),
        KeyBinding::new("space", Confirm, menu),
    ]);
}

type Run = Box<dyn FnOnce(&mut Window, &mut App)>;

pub struct Choice {
    icon: &'static str,
    label: &'static str,
    keys: &'static str,
    enabled: bool,
    run: Run,
}

impl Choice {
    pub fn new(
        icon: &'static str,
        label: &'static str,
        run: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self { icon, label, keys: "", enabled: true, run: Box::new(run) }
    }

    pub fn keys(self, keys: &'static str) -> Self {
        Self { keys, ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
}

pub struct Closed;

pub struct ContextMenu {
    groups: Vec<Vec<Choice>>,
    at: Point<Pixels>,
    picked: Option<usize>,
    focus: FocusHandle,
    back: Option<FocusHandle>,
    _away: Subscription,
}

impl EventEmitter<Closed> for ContextMenu {}

impl ContextMenu {
    pub fn open(
        at: Point<Pixels>,
        groups: Vec<Vec<Choice>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let back = window.focused(cx);
        window.prevent_default();
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let away = cx.on_focus_out(&focus, window, |_, _, _, cx| cx.emit(Closed));
            Self { groups, at, picked: None, focus, back, _away: away }
        })
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.back.take() {
            window.focus(&back, cx);
        }
        cx.emit(Closed);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let enabled: Vec<_> = self.groups.iter().flatten().map(|choice| choice.enabled).collect();
        self.picked = step(&enabled, self.picked, by);
        cx.notify();
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = self.groups.iter().flatten();
        if !all.nth(ix).is_some_and(|choice| choice.enabled) {
            return;
        }
        let chosen = std::mem::take(&mut self.groups).into_iter().flatten().nth(ix);
        self.close(window, cx);
        if let Some(chosen) = chosen {
            window.defer(cx, chosen.run);
        }
    }
}

fn step(enabled: &[bool], from: Option<usize>, by: isize) -> Option<usize> {
    let ready: Vec<_> = (0..enabled.len()).filter(|ix| enabled[*ix]).collect();
    let last = ready.len().checked_sub(1)?;
    let to = match from.and_then(|from| ready.iter().position(|ix| *ix == from)) {
        _ if by == isize::MIN => 0,
        _ if by == isize::MAX => last,
        Some(at) => (at as isize + by).rem_euclid(ready.len() as isize) as usize,
        None if by > 0 => 0,
        None => last,
    };
    Some(ready[to])
}

impl Render for ContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ix = 0;
        let mut rows = vec![];
        for group in self.groups.iter().filter(|group| !group.is_empty()) {
            if ix > 0 {
                let line = div().flex_none().my_1().h(px(1.)).bg(COLOR_BORDER_SUBTLE);
                rows.push(line.into_any_element());
            }
            for choice in group {
                let at = ix;
                let color = if choice.enabled { COLOR_TEXT_MUTED } else { COLOR_SYNTAX_COMMENT };
                let row = div()
                    .id(at)
                    .h(px(ROW_H))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .rounded(px(RADIUS_BADGE))
                    .aria_label(choice.label)
                    .when(choice.enabled && self.picked == Some(at), |d| d.bg(veil(0.13)))
                    .when(choice.enabled, |d| d.cursor_pointer())
                    .when(!choice.enabled, |d| d.opacity(0.5))
                    .child(glyph(choice.icon, 14., color))
                    .child(div().flex_1().min_w_0().truncate().child(choice.label))
                    .when(!choice.keys.is_empty(), |d| d.child(keys(choice.keys)))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.picked != Some(at) {
                            this.picked = Some(at);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(at, window, cx)));
                rows.push(row.into_any_element());
                ix += 1;
            }
        }
        let list = div()
            .id("choices")
            .p_1p5()
            .max_h(window.viewport_size().height - px(2. * EDGE + 2.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(rows);
        let menu = floating()
            .key_context("ContextMenu")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.step(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.step(isize::MAX, cx)))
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .occlude()
            .w(px(WIDTH))
            .rounded(px(RADIUS_NODE_CARD))
            .font_family(sans())
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(COLOR_TEXT_PRIMARY)
            .child(list);
        deferred(anchored().position(self.at).snap_to_window_with_margin(px(EDGE)).child(menu))
            .with_priority(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_skips_what_cannot_be_chosen() {
        let some = [false, true, false, true, true];
        assert_eq!((step(&some, None, 1), step(&some, None, -1)), (Some(1), Some(4)));
        assert_eq!((step(&some, Some(1), 1), step(&some, Some(3), -1)), (Some(3), Some(1)));
        assert_eq!((step(&some, Some(4), 1), step(&some, Some(1), -1)), (Some(1), Some(4)));
        assert_eq!(step(&some, Some(3), isize::MIN), Some(1));
        assert_eq!(step(&some, Some(3), isize::MAX), Some(4));
        assert_eq!(step(&some, Some(0), 1), Some(1), "el ratón pudo dejarlo en una apagada");
        assert_eq!((step(&[false], None, 1), step(&[], None, 1)), (None, None));
    }
}
