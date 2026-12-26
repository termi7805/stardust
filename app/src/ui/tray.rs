use std::path::{Path, PathBuf};

use gpui::{
    Action, AnyElement, App, ClipboardItem, Context, Div, Entity, ExternalPaths, ObjectFit,
    PathPromptOptions, Stateful, StyleRefinement, Window, div, image_cache, img, prelude::*, px,
    retain_all,
};
use stardust_core::{Attachment, Failure};
use stardust_texts::t;

use super::{
    act,
    input::{PastedFiles, TextInput},
    widgets::*,
};
use crate::{
    attach::{Files, is_picture},
    model::Model,
    text::live,
    theme::*,
};

const SIDE: f32 = 32.;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
pub struct AttachFile(pub PathBuf);

pub struct Tray {
    model: Entity<Model>,
    files: Files,
    open: bool,
}

impl Tray {
    pub fn new(model: Entity<Model>, input: &Entity<TextInput>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(input, |this, _, pasted: &PastedFiles, cx| this.paste(&pasted.0, cx)).detach();
        Self { model, files: Files::default(), open: false }
    }

    pub fn files(&self) -> &Files {
        &self.files
    }

    pub fn set(&mut self, files: Files, cx: &mut Context<Self>) -> Files {
        cx.notify();
        std::mem::replace(&mut self.files, files)
    }

    fn told(&self, result: Result<(), Failure>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            act(&self.model, cx, |m| m.fail(e.into()));
        }
        cx.notify();
    }

    pub fn add(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        let added = self.files.add(paths);
        let well = added.is_ok();
        self.told(added, cx);
        well
    }

    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) {
        let pasted = self.files.paste(item);
        self.told(pasted, cx);
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.open, true) {
            return;
        }
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!(attach.choose).into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.open = false;
                match answer {
                    Ok(Ok(paths)) => {
                        this.add(paths.unwrap_or_default(), cx);
                    }
                    _ => act(&this.model, cx, |m| m.fail(live!(attach.picker_failed))),
                }
            });
        })
        .detach();
    }

    pub fn button(this: &Entity<Self>) -> Stateful<Div> {
        let tray = this.clone();
        icon_button("attach", "plus", t!(attach.add), Look::Ghost, true)
            .on_click(move |_, _, cx| tray.update(cx, |tray, cx| tray.browse(cx)))
    }
}

pub fn drops<E: InteractiveElement>(tray: &Entity<Tray>, place: E) -> E {
    let tray = tray.clone();
    place.drag_over(|style: StyleRefinement, _: &ExternalPaths, _, _| style.bg(veil(0.05))).on_drop(
        move |paths: &ExternalPaths, _, cx: &mut App| {
            tray.update(cx, |tray, cx| tray.add(paths.paths().to_vec(), cx));
        },
    )
}

fn chip(name: String, path: &Path) -> Div {
    let whole = path.to_path_buf();
    let icon = move || {
        div()
            .size(px(SIDE))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_BADGE))
            .bg(veil(0.05))
            .child(file_glyph(&whole, 16.))
            .into_any_element()
    };
    let picture: AnyElement = match is_picture(path) {
        true => img(path.to_path_buf())
            .size(px(SIDE))
            .flex_none()
            .rounded(px(RADIUS_BADGE))
            .object_fit(ObjectFit::Cover)
            .with_fallback(icon)
            .into_any_element(),
        false => icon(),
    };
    div()
        .max_w(px(240.))
        .p_1()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(COLOR_BORDER_SUBTLE)
        .bg(COLOR_SURFACE_PANEL)
        .text_size(SMALL)
        .child(picture)
        .child(div().min_w_0().truncate().child(name))
}

pub fn sent(files: &[Attachment], place: u64) -> impl IntoElement {
    let chips = files.iter().enumerate().map(|(ix, file)| {
        let path = file.path.clone();
        chip(file.name.clone(), &file.path)
            .pr_3()
            .id(("sent-file", ix))
            .cursor_pointer()
            .hover(|s| s.border_color(COLOR_BORDER_STRONG))
            .on_click(move |_, _, cx| cx.reveal_path(&path))
    });
    div()
        .id(("sent-files", place))
        .max_w(px(600.))
        .flex()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap_2()
        .children(chips)
}

impl Render for Tray {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chips = self.files.all().iter().enumerate().map(|(ix, file)| {
            let remove = icon_button(("detach", ix), "close", t!(attach.remove), Look::Ghost, true)
                .size(px(22.))
                .flex_none()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.files.remove(ix);
                    cx.notify();
                }));
            chip(file.name(), &file.path).child(remove)
        });
        let chips = div().flex().flex_wrap().items_center().gap_2().children(chips);
        image_cache(retain_all("attached")).w_full().pb_1().child(chips)
    }
}
