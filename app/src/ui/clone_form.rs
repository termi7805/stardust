use std::path::{Path, PathBuf};

use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, Window, div, prelude::*,
    relative,
};
use stardust_core::{Failure, GithubRepo, protocol::CloneStage};
use stardust_texts::t;

use super::{
    Confirm, act,
    folder_picker::{FolderPicker, Picked},
    input::{Changed, TextInput},
    session_start::expand_home,
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Cloning, Create, Model},
    text::{Live, live},
    theme::*,
};

pub struct CloneForm {
    model: Entity<Model>,
    source: Entity<TextInput>,
    dest: Entity<TextInput>,
    picker: Entity<FolderPicker>,
    parent: Option<PathBuf>,
    name: Entity<TextInput>,
    proposed: (String, String),
    pub error: Option<Live>,
    working: bool,
}

impl CloneForm {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::PROJECTS | Changes::STATUS, cx);
        let source = cx.new(|cx| TextInput::new(|| t!(clone.source_hint), 1, cx));
        cx.subscribe(&source, |this, _, _: &Changed, cx| this.propose(cx)).detach();
        let dest = cx.new(|cx| TextInput::new(|| t!(folder.example), 1, cx));
        let picker = cx.new(|cx| FolderPicker::new(Some(|| t!(clone.dest)), dest.clone(), cx));
        cx.subscribe(&picker, |this, _, Picked(folder), cx| {
            this.parent = Some(folder.clone());
            this.proposed.0 = this.dest.read(cx).text().to_owned();
            this.propose(cx);
        })
        .detach();
        Self {
            model,
            source,
            dest,
            picker,
            parent: None,
            name: cx.new(|cx| TextInput::new(|| t!(clone.name_hint), 1, cx)),
            proposed: Default::default(),
            error: None,
            working: false,
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        for input in [&self.source, &self.dest, &self.name] {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        (self.parent, self.proposed) = Default::default();
    }

    fn propose(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let name = GithubRepo::parse(self.source.read(cx).text()).ok().map(|repo| repo.name);
        let last = self.model.read(cx).projects.last().map(|p| p.repo.as_path());
        let dest = proposed_dest(self.parent.as_deref(), last, name.as_deref());
        let next = (dest, name.unwrap_or_default());
        let fields =
            [(&self.dest, &self.proposed.0, &next.0), (&self.name, &self.proposed.1, &next.1)];
        for (input, old, new) in fields {
            let text = input.read(cx).text();
            if (text.is_empty() || text == old) && text != new {
                input.update(cx, |input, cx| input.set_text(new.clone(), cx));
            }
        }
        self.proposed = next;
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let source = self.source.read(cx).text().trim().to_owned();
        if source.is_empty() || !model.online() || model.creating == Create::Sending {
            return;
        }
        self.error = None;
        match GithubRepo::parse(&source) {
            Err(e) => self.error = Some(Failure::from(e).into()),
            Ok(repo) => {
                let or = |input: &Entity<TextInput>, default: String| {
                    let text = input.read(cx).text().trim();
                    if text.is_empty() { default } else { text.to_owned() }
                };
                let name = or(&self.name, repo.name);
                let dest = expand_home(&or(&self.dest, self.proposed.0.clone()));
                if dest.is_absolute() {
                    act(&self.model, cx, |m| m.clone_project(name, source, dest));
                } else {
                    self.error = Some(live!(folder.not_absolute));
                }
            }
        }
        cx.notify();
    }

    fn fields(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let ready = model.online() && !self.source.read(cx).text().trim().is_empty();
        column()
            .child(field(t!(clone.source), &self.source))
            .child(self.picker.clone())
            .child(field(t!(common.name), &self.name))
            .children(self.error.as_ref().map(|e| fault(&e.to_string())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        muted()
                            .flex_1()
                            .min_w_0()
                            .text_size(SMALL)
                            .line_height(px(17.))
                            .child(t!(clone.note)),
                    )
                    .child(
                        button("clone", t!(clone.start), Look::Solid(COLOR_ACCENT_CERENKOV), ready)
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    ),
            )
    }

    fn working(&self, cloning: &Cloning, cx: &App) -> Div {
        let (stage, percent) = match cloning.progress {
            _ if cloning.cancelling => (t!(clone.cancelling), None),
            None => (t!(clone.connecting), None),
            Some((CloneStage::Downloading, n)) => (t!(clone.downloading), Some(n)),
            Some((CloneStage::Unpacking, n)) => (t!(clone.unpacking), Some(n)),
            Some((CloneStage::Writing, n)) => (t!(clone.writing), Some(n)),
        };
        let source = self.source.read(cx).text().trim();
        let title = GithubRepo::parse(source).map_or_else(|_| String::new(), |r| r.to_string());
        let (model, enabled) = (self.model.clone(), !cloning.cancelling);
        column()
            .child(
                card()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(sign("logo-github", COLOR_TEXT_PRIMARY))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t!(clone.title, name = title)),
                                    )
                                    .child(
                                        muted()
                                            .truncate()
                                            .text_size(SMALL)
                                            .child(short_path(&cloning.dest)),
                                    ),
                            )
                            .child(
                                button("cancel-clone", t!(common.cancel), Look::Soft, enabled)
                                    .on_click(move |_, _, cx| {
                                        act(&model, cx, |m| m.cancel_clone())
                                    }),
                            ),
                    )
                    .child(
                        div().h(px(4.)).rounded_full().bg(veil(0.1)).overflow_hidden().child(
                            div()
                                .h_full()
                                .w(relative(f32::from(percent.unwrap_or(0)) / 100.))
                                .rounded_full()
                                .bg(COLOR_ACCENT_CERENKOV),
                        ),
                    )
                    .child(
                        muted()
                            .flex()
                            .justify_between()
                            .text_size(SMALL)
                            .child(stage)
                            .children(percent.map(|n| format!("{n} %"))),
                    ),
            )
            .child(muted().text_size(SMALL).child(t!(clone.background)))
    }
}

fn proposed_dest(parent: Option<&Path>, last: Option<&Path>, name: Option<&str>) -> String {
    match (parent, name) {
        (Some(parent), Some(name)) => short_path(&parent.join(name)),
        (Some(parent), None) => short_path(parent),
        (None, Some(name)) => short_path(&home_for(last).join(name)),
        (None, None) => String::new(),
    }
}

fn home_for(last: Option<&Path>) -> PathBuf {
    let beside = last.and_then(Path::parent).filter(|p| p.parent().is_some());
    beside.map_or_else(|| expand_home(t!(folder.projects)), Path::to_owned)
}

pub(super) fn column() -> Div {
    div().w_full().flex().flex_col().gap_4()
}

pub(super) fn field(label: &'static str, input: &Entity<TextInput>) -> Div {
    div().flex().flex_col().gap_1p5().child(heading(label)).child(input.clone())
}

impl Focusable for CloneForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.source.focus_handle(cx)
    }
}

impl Render for CloneForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let working = self.model.read(cx).cloning.is_some();
        if std::mem::replace(&mut self.working, working) && !working {
            window.focus(&self.source.focus_handle(cx), cx);
        }
        let content = match &self.model.read(cx).cloning {
            Some(cloning) => self.working(cloning, cx),
            None => self.fields(cx),
        };
        div()
            .w_full()
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.start(cx)))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clone_goes_next_to_the_last_project() {
        assert_eq!(home_for(Some(Path::new("/datos/repos/x"))), Path::new("/datos/repos"));
        stardust_texts::set_lang(stardust_texts::Lang::Es);
        assert!(home_for(None).ends_with("proyectos"));
        assert!(home_for(Some(Path::new("/x"))).ends_with("proyectos"), "no en la raíz");
    }

    #[test]
    fn a_picked_folder_holds_the_clone() {
        let (picked, last) = (Some(Path::new("/datos/otros")), Some(Path::new("/datos/repos/x")));
        let inside = |folder| Path::new(folder).join("mi-repo").display().to_string();
        assert_eq!(proposed_dest(picked, last, Some("mi-repo")), inside("/datos/otros"));
        assert_eq!(proposed_dest(picked, last, None), "/datos/otros");
        assert_eq!(proposed_dest(None, last, Some("mi-repo")), inside("/datos/repos"));
        assert_eq!(proposed_dest(None, last, None), "");
    }

    #[test]
    fn the_home_folder_can_be_picked() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(expand_home(&short_path(&home)), home);
    }
}
