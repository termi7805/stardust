use gpui::{Context, Div, Entity, Focusable, ScrollAnchor, Task, Window, div, prelude::*};
use stardust_system::editor::{Search, name_of};
use stardust_texts::t;

use super::SettingsView;
use crate::{
    editors::{self, OWN, OwnCommand},
    settings::Settings,
    text::live,
    theme::*,
    ui::{
        act,
        clone_form::field,
        editor::fences,
        input::{TextInput, Typed},
        widgets::*,
    },
};

const ROWS: usize = 3;

pub struct EditorsState {
    found: Option<Vec<(&'static str, &'static str)>>,
    chosen: Option<String>,
    writing: bool,
    program: Entity<TextInput>,
    args: Entity<TextInput>,
    trouble: Option<String>,
    seeking: bool,
    looking: Task<()>,
}

impl EditorsState {
    pub fn new(cx: &mut Context<SettingsView>) -> Self {
        let program = cx.new(|cx| TextInput::new(|| t!(editor.program_hint), 1, cx));
        let args = cx.new(|cx| TextInput::new(|| "{path}", ROWS, cx));
        for input in [&program, &args] {
            cx.subscribe(input, |this, _, _: &Typed, cx| {
                this.editors.trouble = None;
                cx.notify();
            })
            .detach();
        }
        let (found, chosen, trouble, looking) = (None, None, None, Task::ready(()));
        Self { found, chosen, writing: false, program, args, trouble, seeking: false, looking }
    }

    fn written(&self, cx: &Context<SettingsView>) -> OwnCommand {
        let args = self.args.read(cx).text().lines().filter(|line| !line.is_empty());
        OwnCommand {
            program: self.program.read(cx).text().trim().to_owned(),
            args: args.map(Into::into).collect(),
        }
    }
}

impl SettingsView {
    pub fn show_editors(&mut self, cx: &mut Context<Self>) {
        self.editors.seeking = true;
        cx.notify();
    }

    pub(super) fn seek_editors(
        &mut self,
        anchor: &ScrollAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.editors.seeking) {
            anchor.scroll_to(window, cx);
            window.on_next_frame(|window, _| window.refresh());
        }
    }

    pub(super) fn read_editors(&mut self, cx: &mut Context<Self>) {
        let Settings { editor, editor_command, .. } = Settings::load();
        self.editors.writing = editor.as_deref() == Some(OWN);
        (self.editors.chosen, self.editors.trouble) = (editor, None);
        let OwnCommand { program, args } = editor_command;
        self.editors.program.update(cx, |input, cx| input.set_text(program, cx));
        self.editors.args.update(cx, |input, cx| input.set_text(args.join("\n"), cx));
        self.look_for_editors(cx);
    }

    pub(super) fn look_for_editors(&mut self, cx: &mut Context<Self>) {
        let fences = fences(self.model.read(cx));
        let found = cx.background_spawn(async move { Search::here(fences).installed() });
        self.editors.looking = cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.editors.found = Some(found);
                cx.notify();
            });
        });
    }

    fn choose_editor(&mut self, id: &str, cx: &mut Context<Self>) {
        self.editors.chosen = Some(id.into());
        self.editors.writing = id == OWN;
        self.save(Settings { editor: Some(id.into()), ..Settings::load() }, cx);
        cx.notify();
    }

    fn write_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.writing = true;
        match Settings::load().editor_command.program.is_empty() {
            true => window.focus(&self.editors.program.focus_handle(cx), cx),
            false => self.choose_editor(OWN, cx),
        }
        cx.notify();
    }

    fn save_command(&mut self, cx: &mut Context<Self>) {
        let command = self.editors.written(cx);
        cx.notify();
        let search = Search::here(fences(self.model.read(cx)));
        if let Err(trouble) = search.program(&command.program) {
            self.editors.trouble = Some(editors::worded(&trouble, ""));
            return;
        }
        self.editors.trouble = None;
        self.editors.chosen = Some(OWN.into());
        let editor = Some(OWN.into());
        self.save(Settings { editor, editor_command: command, ..Settings::load() }, cx);
        act(&self.model, cx, |m| m.inform(live!(editor.saved)));
    }

    pub(super) fn editors(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.editors;
        let note = |text: String| muted().px_4().pb_3().text_size(SMALL).child(text);
        let known = state.found.iter().flatten().enumerate().map(|(ix, &(id, name))| {
            let active = !state.writing && state.chosen.as_deref() == Some(id);
            tab(("editor", ix), name, active)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_editor(id, cx)))
        });
        let known: Vec<_> = known.collect();
        let own = tab("own-editor", t!(editor.own), state.writing)
            .on_click(cx.listener(|this, _, window, cx| this.write_command(window, cx)));
        let gone = state.chosen.as_deref().filter(|id| !state.writing && *id != OWN);
        let gone = gone.zip(state.found.as_ref());
        let gone = gone.filter(|(id, found)| found.iter().all(|(known, _)| known != id));
        let gone = gone.map(|(id, _)| match name_of(id) {
            Some(editor) => t!(editor.chosen_gone, editor = editor),
            None => t!(editor.unknown).into(),
        });
        let told = match &state.found {
            None => Some(t!(editor.looking).to_owned()),
            Some(found) if found.is_empty() => Some(t!(editor.none).to_owned()),
            Some(_) => None,
        };
        card()
            .child(div().p_2().flex().flex_wrap().gap_1().children(known).child(own))
            .children(told.map(note))
            .children(gone.map(|text| note(text).text_color(COLOR_SEMANTIC_FAULT)))
            .when(state.writing, |d| d.child(self.own_command(cx)))
    }

    fn own_command(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.editors;
        let ready = !state.program.read(cx).text().trim().is_empty();
        let save = button("save-editor", t!(editor.save), Look::Soft, ready);
        let save = save
            .when(ready, |save| save.on_click(cx.listener(|this, _, _, cx| this.save_command(cx))));
        div()
            .p_4()
            .border_t_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .flex()
            .flex_col()
            .gap_4()
            .child(field(t!(editor.program), &state.program))
            .child(
                field(t!(editor.args), &state.args)
                    .child(muted().text_size(SMALL).child(t!(editor.args_note))),
            )
            .children(state.trouble.as_ref().map(|trouble| fault(trouble)))
            .child(div().flex().justify_end().child(save))
    }
}
