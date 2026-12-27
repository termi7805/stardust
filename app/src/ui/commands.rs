use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use gpui::{
    App, Context, Div, Entity, EventEmitter, Focusable, MouseButton, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, deferred, div, prelude::*, uniform_list,
};
use stardust_core::{Backend, protocol::AgentCommand};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, SelectDown, SelectUp,
    input::{TextInput, Typed},
    widgets::*,
};
use crate::{
    fuzzy,
    model::Model,
    scale::{Part, keep},
    theme::*,
};

const ROW_H: f32 = 32.;
const MAX_ROWS: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    Model,
    Effort,
    Rename,
    Clear,
}

impl Own {
    pub const ALL: [Self; 4] = [Self::Model, Self::Effort, Self::Rename, Self::Clear];

    pub fn name(self) -> &'static str {
        match self {
            Self::Model => "/model",
            Self::Effort => "/effort",
            Self::Rename => "/rename",
            Self::Clear => "/clear",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Model => t!(commands.model),
            Self::Effort => t!(commands.effort),
            Self::Rename => t!(commands.rename),
            Self::Clear => t!(commands.clear),
        }
    }

    pub fn typed(text: &str) -> Option<(Self, &str)> {
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let own = Self::ALL.into_iter().find(|own| own.name() == name)?;
        Some((own, rest.trim()))
    }
}

pub struct Asked(pub Own, pub String);

#[derive(Clone, Copy)]
struct Offered<'a> {
    name: &'a str,
    description: Option<&'a str>,
    own: Option<Own>,
}

pub struct CommandMenu {
    model: Entity<Model>,
    input: Entity<TextInput>,
    owned: &'static [Own],
    backend: Backend,
    repo: PathBuf,
    typed: Option<String>,
    selected: usize,
    dismissed: bool,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<Asked> for CommandMenu {}

impl CommandMenu {
    pub fn new(
        model: Entity<Model>,
        input: Entity<TextInput>,
        owned: &'static [Own],
        cx: &mut Context<Self>,
    ) -> Self {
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
        let scroll = keep(UniformListScrollHandle::new(), Part::Interface, cx);
        let (backend, repo) = (Backend::default(), PathBuf::new());
        Self {
            model,
            input,
            owned,
            backend,
            repo,
            typed: None,
            selected: 0,
            dismissed: false,
            scroll,
        }
    }

    fn matches<'a>(&'a self, cx: &'a App) -> Vec<Offered<'a>> {
        let typed = self.typed.as_deref().filter(|_| !self.dismissed);
        let known = || self.model.read(cx).commands(self.backend, &self.repo);
        typed.map_or(vec![], |typed| matching(typed, together(self.owned, known())))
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
        if let Some(own) = command.own {
            let rest = rest.to_owned();
            return cx.emit(Asked(own, rest));
        }
        let text = format!("{} {rest}", command.name);
        self.input.update(cx, |input, cx| input.rewrite(&text, cx));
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

fn together<'a>(owned: &[Own], known: Vec<&'a AgentCommand>) -> Vec<Offered<'a>> {
    let own = owned.iter().map(|own| Offered {
        name: own.name(),
        description: Some(own.description()),
        own: Some(*own),
    });
    let theirs = known.into_iter().filter(|c| Own::ALL.iter().all(|own| own.name() != c.name));
    let theirs =
        theirs.map(|c| Offered { name: &c.name, description: c.description.as_deref(), own: None });
    own.chain(theirs).collect()
}

fn matching<'a>(typed: &str, mut known: Vec<Offered<'a>>) -> Vec<Offered<'a>> {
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
                let shown = this.matches(cx).into_iter().map(|command| {
                    let text = |text: &str| SharedString::from(text.to_owned());
                    (text(command.name), command.description.map(text))
                });
                let shown: Vec<_> = shown.enumerate().skip(range.start).take(range.len()).collect();
                shown
                    .into_iter()
                    .map(|(ix, (name, description))| {
                        row(ix, ix == selected)
                            .tab_stop(false)
                            .w_full()
                            .aria_label(name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick(ix, window, cx);
                            }))
                            .child(div().flex_none().max_w(px(320.)).truncate().child(name))
                            .children(description.map(|description| {
                                muted().flex_1().min_w_0().truncate().child(description)
                            }))
                    })
                    .collect()
            }),
        );
        floating()
            .w_full()
            .max_w(px(super::conversation::TEXT_W))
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
        let known = ["/compact", "/init", "/clear", "/code-review", "$revisar"].map(command);
        let known = together(&[Own::Clear], known.iter().collect());
        matching(typed, known).into_iter().map(|c| c.name.to_owned()).collect()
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
    fn stardust_answers_its_own_commands() {
        assert_eq!(Own::typed("/model"), Some((Own::Model, "")));
        assert_eq!(Own::typed("/rename  Otro título "), Some((Own::Rename, "Otro título")));
        assert_eq!(Own::typed("/clear\n"), Some((Own::Clear, "")));
        for text in ["", "/", "/models", "/model/x", "usa /model", "/compact"] {
            assert_eq!(Own::typed(text), None, "{text:?}");
        }
        let names = together(&Own::ALL, vec![]).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names, ["/model", "/effort", "/rename", "/clear"]);
    }

    #[test]
    fn typing_filters_the_commands_with_the_same_sign() {
        assert_eq!(found("/"), ["/clear", "/compact", "/init", "/code-review"]);
        assert_eq!(found("/com"), ["/compact"]);
        assert_eq!(found("/review"), ["/code-review"]);
        assert_eq!(found("$"), ["$revisar"]);
        assert!(found("/home/x/a.rs").is_empty() && found("-").is_empty());
        assert!(matching("/", vec![]).is_empty());
    }
}
