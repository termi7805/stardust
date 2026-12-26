use std::path::PathBuf;

use gpui::{Context, Entity, EventEmitter, PathPromptOptions, Window, div, prelude::*};
use stardust_texts::t;

use super::{
    input::{Changed, Hint, TextInput},
    widgets::*,
};
use crate::theme::*;

pub struct Picked(pub PathBuf);

pub struct FolderPicker {
    label: Option<Hint>,
    input: Entity<TextInput>,
    open: bool,
    failed: bool,
}

impl EventEmitter<Picked> for FolderPicker {}

impl FolderPicker {
    pub fn new(label: Option<Hint>, input: Entity<TextInput>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&input, |this, _, _: &Changed, cx| {
            this.failed = false;
            cx.notify();
        })
        .detach();
        Self { label, input, open: false, failed: false }
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        (self.open, self.failed) = (true, false);
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!(folder.choose).into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.open = false;
                match answer {
                    Ok(Ok(paths)) => {
                        if let Some(folder) = paths.and_then(|paths| paths.into_iter().next()) {
                            this.input
                                .update(cx, |input, cx| input.rewrite(&short_path(&folder), cx));
                            cx.emit(Picked(folder));
                        }
                    }
                    _ => this.failed = true,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for FolderPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let browse = button("browse", "", Look::Soft, true)
            .aria_label(t!(folder.choose_folder))
            .h_auto()
            .child(glyph("folder", 15., COLOR_TEXT_PRIMARY))
            .child(t!(folder.browse))
            .on_click(cx.listener(|this, _, _, cx| this.browse(cx)));
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .children(self.label.map(|label| heading(label())))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(browse),
            )
            .when(self.failed, |d| {
                d.child(
                    div()
                        .text_size(SMALL)
                        .text_color(COLOR_SEMANTIC_FAULT)
                        .child(t!(folder.picker_failed)),
                )
            })
    }
}
