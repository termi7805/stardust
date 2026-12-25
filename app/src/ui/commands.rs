use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use gpui::{
    App, Context, Div, Entity, Focusable, MouseButton, ScrollStrategy, UniformListScrollHandle,
    Window, deferred, div, prelude::*, px, uniform_list,
};
use stardust_core::{Backend, protocol::AgentCommand};

use super::{
    Confirm, Dismiss, SelectDown, SelectUp,
    input::{TextInput, Typed},
    widgets::*,
};
use crate::{fuzzy, model::Model, theme::*};

const ROW_H: f32 = 32.;
const MAX_ROWS: usize = 7;

pub struct CommandMenu {
    model: Entity<Model>,
    input: Entity<TextInput>,
    backend: Backend,
    repo: PathBuf,
    typed: Option<String>,
    selected: usize,
    dismissed: bool,
    scroll: UniformListScrollHandle,
}

impl CommandMenu {
    pub fn new(model: Entity<Model>, input: Entity<TextInput>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&input, |this, input, _: &Typed, cx| {
            this.typed = typed(input.read(cx).before_cursor()).map(Into::into);
            this.select(0, cx);
        })
        .detach();
        cx.observe(&input, |this, input, cx| {
            let before = input.read(cx).before_cursor();
            this.dismissed &= typed(before).is_some();
            if this.typed.as_deref().is_some_and(|typed| typed != before) {
                this.typed = None;
                cx.notify();
            }
        })
        .detach();
        let scroll = UniformListScrollHandle::new();
        let (backend, repo) = (Backend::default(), PathBuf::new());
        Self { model, input, backend, repo, typed: None, selected: 0, dismissed: false, scroll }
    }

    fn matches<'a>(&self, cx: &'a App) -> Vec<&'a AgentCommand> {
        let typed = self.typed.as_deref().filter(|_| !self.dismissed);
        let known = || self.model.read(cx).commands(self.backend, &self.repo);
        typed.map_or(vec![], |typed| matching(typed, known()))
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let len = self.matches(cx).len();
        if len > 0 {
            let from = self.selected.min(len - 1) as isize;
            self.select((from + by).rem_euclid(len as isize) as usize, cx);
        }
    }

    fn pick(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.matches(cx);
        let Some(command) = all.get(ix).or(all.last()) else { return };
        let input = self.input.read(cx);
        let rest = input.text()[input.before_cursor().len()..].trim_start();
        let text = format!("{} {rest}", command.name);
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        window.focus(&self.input.focus_handle(cx), cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismissed = true;
        cx.notify();
    }
}

pub fn attach(
    menu: &Entity<CommandMenu>,
    (backend, repo): (Backend, &Path),
    composer: Div,
    window: &Window,
    cx: &mut App,
) -> Div {
    menu.update(cx, |menu, _| (menu.backend, menu.repo) = (backend, repo.into()));
    let state = menu.read(cx);
    let focused = state.input.focus_handle(cx).is_focused(window);
    if !focused || state.matches(cx).is_empty() {
        return composer.key_context("Composer");
    }
    let act = |run: fn(&mut CommandMenu, &mut Window, &mut Context<CommandMenu>)| {
        let menu = menu.clone();
        move |window: &mut Window, cx: &mut App| {
            menu.update(cx, |menu, cx| run(menu, window, cx));
        }
    };
    let up = act(|menu, _, cx| menu.step(-1, cx));
    let down = act(|menu, _, cx| menu.step(1, cx));
    let confirm = act(|menu, window, cx| menu.pick(menu.selected, window, cx));
    let dismiss = act(|menu, _, cx| menu.dismiss(cx));
    let list = div()
        .absolute()
        .bottom_full()
        .left_0()
        .w_full()
        .px_6()
        .flex()
        .justify_center()
        .child(deferred(menu.clone()));
    composer
        .key_context("Composer Commands")
        .on_action(move |_: &SelectUp, window, cx| up(window, cx))
        .on_action(move |_: &SelectDown, window, cx| down(window, cx))
        .on_action(move |_: &Confirm, window, cx| confirm(window, cx))
        .on_action(move |_: &Dismiss, window, cx| dismiss(window, cx))
        .relative()
        .child(list)
}

fn typed(before: &str) -> Option<&str> {
    let sign = before.chars().next()?;
    let command = !sign.is_alphanumeric() && !before.contains(char::is_whitespace);
    command.then_some(before)
}

fn matching<'a>(typed: &str, mut known: Vec<&'a AgentCommand>) -> Vec<&'a AgentCommand> {
    let Some(sign) = typed.chars().next() else { return vec![] };
    known.retain(|c| c.name.starts_with(sign));
    let names = known.iter().map(|c| &c.name[sign.len_utf8()..]);
    let found = fuzzy::filter(&typed[sign.len_utf8()..], names);
    found.into_iter().map(|ix| known[ix]).collect()
}

impl Render for CommandMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let len = self.matches(cx).len();
        let rows = uniform_list(
            "commands",
            len,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let selected = this.selected.min(len.saturating_sub(1));
                let shown: Vec<_> = this.matches(cx).into_iter().cloned().collect();
                range
                    .filter_map(|ix| Some((ix, shown.get(ix)?)))
                    .map(|(ix, command)| {
                        row(ix, ix == selected)
                            .tab_stop(false)
                            .w_full()
                            .aria_label(command.name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick(ix, window, cx);
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(320.))
                                    .truncate()
                                    .child(command.name.clone()),
                            )
                            .children(command.description.clone().map(|description| {
                                muted().flex_1().min_w_0().truncate().child(description)
                            }))
                    })
                    .collect()
            }),
        );
        floating()
            .w_full()
            .max_w(px(super::session::TEXT_W))
            .p_1p5()
            .occlude()
            .rounded(px(RADIUS_NODE_CARD))
            .text_size(TEXT)
            .line_height(LINE)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .child(
                div()
                    .h(px(len.clamp(1, MAX_ROWS) as f32 * ROW_H))
                    .child(rows.track_scroll(&self.scroll).size_full()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(typed: &str) -> Vec<String> {
        let command = |name: &str| AgentCommand { name: name.into(), description: None };
        let known = ["/compact", "/init", "/code-review", "$revisar"].map(command);
        matching(typed, known.iter().collect()).into_iter().map(|c| c.name.clone()).collect()
    }

    #[test]
    fn a_command_is_only_typed_at_the_start() {
        assert_eq!((typed("/"), typed("/com")), (Some("/"), Some("/com")));
        assert_eq!(typed("$rev"), Some("$rev"));
        for text in ["", "hola", "hola /com", "/compact ", "/compact\nya", " /com"] {
            assert_eq!(typed(text), None, "{text:?}");
        }
    }

    #[test]
    fn typing_filters_the_commands_with_the_same_sign() {
        assert_eq!(found("/"), ["/compact", "/init", "/code-review"]);
        assert_eq!(found("/com"), ["/compact"]);
        assert_eq!(found("/review"), ["/code-review"]);
        assert_eq!(found("$"), ["$revisar"]);
        assert!(found("/home/x/a.rs").is_empty() && found("-").is_empty());
        assert!(matching("/", vec![]).is_empty());
    }
}
