use gpui::{Context, Entity, Focusable, Window, div, prelude::*};
use stardust_texts::t;

use super::{field, named};
use crate::{
    own::{Draft, Net, joined, parts, words},
    theme::*,
    ui::{input::Hint, input::TextInput, widgets::*},
};

pub struct ModuleForm {
    is_new: bool,
    from_git: bool,
    net: usize,
    name: Entity<TextInput>,
    command: Entity<TextInput>,
    files: Entity<TextInput>,
    places: Entity<TextInput>,
    sites: Entity<TextInput>,
}

pub struct GitForm {
    from: Entity<TextInput>,
    commit: Entity<TextInput>,
}

fn input<T: 'static>(hint: Hint, text: &str, cx: &mut Context<T>) -> Entity<TextInput> {
    let input = cx.new(|cx| TextInput::new(hint, 1, cx));
    input.update(cx, |input, cx| input.set_text(text.to_owned(), cx));
    cx.observe(&input, |_, _, cx| cx.notify()).detach();
    input
}

fn text<T>(input: &Entity<TextInput>, cx: &Context<T>) -> String {
    input.read(cx).text().trim().to_owned()
}

impl ModuleForm {
    pub fn new(draft: Option<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let is_new = draft.is_none();
        let draft = draft.unwrap_or(Draft {
            name: String::new(),
            command: vec![],
            files: vec![],
            places: vec![],
            net: Net::Closed,
            from_git: false,
        });
        let (net, sites) = match draft.net {
            Net::Closed => (0, String::new()),
            Net::Sites(sites) => (1, sites.join(", ")),
            Net::Open => (2, String::new()),
        };
        let form = Self {
            is_new,
            from_git: draft.from_git,
            net,
            name: input(|| t!(own.name_hint), &draft.name, cx),
            command: input(|| t!(own.command_hint), &joined(&draft.command), cx),
            files: input(|| t!(own.files_hint), &draft.files.join(", "), cx),
            places: input(|| t!(own.places_hint), &draft.places.join(", "), cx),
            sites: input(|| t!(own.sites_hint), &sites, cx),
        };
        let first = match (is_new, form.from_git) {
            (true, _) => &form.name,
            (false, false) => &form.command,
            (false, true) => &form.places,
        };
        window.focus(&first.focus_handle(cx), cx);
        form
    }

    pub fn written(&self, cx: &Context<Self>) -> Draft {
        Draft {
            name: text(&self.name, cx),
            command: words(&text(&self.command, cx)),
            files: parts(&text(&self.files, cx)),
            places: parts(&text(&self.places, cx)),
            net: match self.net {
                0 => Net::Closed,
                1 => Net::Sites(parts(&text(&self.sites, cx))),
                _ => Net::Open,
            },
            from_git: self.from_git,
        }
    }

    pub fn is_ready(&self, cx: &Context<Self>) -> bool {
        let draft = self.written(cx);
        let runs = self.from_git || !draft.name.is_empty() && !draft.command.is_empty();
        runs && draft.net != Net::Sites(vec![])
    }
}

impl Render for ModuleForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nets = [t!(own.no_network), t!(own.some_sites), t!(own.whole_network)];
        let nets = nets.into_iter().enumerate().map(|(ix, label)| {
            let on = self.net == ix;
            tab(("net", ix), label, on).aria_selected(on).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.net = ix;
                    cx.notify();
                },
            ))
        });
        let nets = div().flex().flex_wrap().gap_1().children(nets);
        let code = |label, input: &Entity<TextInput>| {
            field(label).child(div().flex_1().min_w_0().font_family(mono()).child(input.clone()))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(self.is_new, |d| d.child(code(t!(own.name), &self.name)))
            .when(!self.from_git, |d| {
                d.child(code(t!(own.command), &self.command))
                    .child(code(t!(own.files), &self.files))
            })
            .child(code(t!(own.reads), &self.places))
            .child(field(t!(own.network)).child(nets))
            .when(self.net == 1, |d| d.child(code(t!(own.sites), &self.sites)))
            .child(muted().text_size(SMALL).child(t!(own.save_note)))
    }
}

impl GitForm {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let from = input(|| t!(own.origin_hint), "", cx);
        window.focus(&from.focus_handle(cx), cx);
        Self { from, commit: input(|| t!(own.commit_hint), "", cx) }
    }

    pub fn written(&self, cx: &Context<Self>) -> (String, String) {
        (text(&self.from, cx), text(&self.commit, cx))
    }
}

impl Render for GitForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(named(t!(own.origin), &self.from))
            .child(named(t!(own.commit), &self.commit))
            .child(muted().text_size(SMALL).child(t!(own.git_note)))
    }
}
