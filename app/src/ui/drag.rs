use std::path::PathBuf;

use gpui::{
    App, Context, ExternalDragPayload, ExternalPaths, FileDragPaths, Pixels, Point, Render,
    Stateful, StyleRefinement, Window, div, prelude::*, px,
};

use super::widgets::*;
use crate::{attach::shown_name, files::Root, theme::*};

#[derive(Clone)]
pub struct Dragged {
    pub root: Root,
    pub path: PathBuf,
    pub folder: bool,
}

impl Dragged {
    fn whole(&self) -> PathBuf {
        self.root.join(&self.path)
    }
}

struct Ghost {
    dragged: Dragged,
    grip: Point<Pixels>,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let icon = match self.dragged.folder {
            true => glyph("folder", 16., COLOR_TEXT_MUTED).into_any_element(),
            false => file_glyph(&self.dragged.path, 16.),
        };
        let chip = floating()
            .max_w(px(260.))
            .px_2p5()
            .py_1()
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(COLOR_TEXT_PRIMARY)
            .child(icon)
            .child(div().min_w_0().truncate().child(shown_name(&self.dragged.path)));
        div().pl(self.grip.x + px(10.)).pt(self.grip.y + px(6.)).child(chip)
    }
}

pub fn draggable<E>(place: Stateful<E>, dragged: Dragged) -> Stateful<E>
where
    Stateful<E>: StatefulInteractiveElement,
{
    place
        .on_drag(dragged, |dragged, grip, _, cx| {
            let dragged = dragged.clone();
            cx.new(|_| Ghost { dragged, grip })
        })
        .external_drag_payload(|dragged: &Dragged, _, _| {
            let entry = (dragged.whole(), dragged.folder);
            Some(ExternalDragPayload::Files(FileDragPaths::new([entry])))
        })
}

pub fn takes<E: InteractiveElement>(
    place: E,
    lit: f32,
    run: impl Fn(Vec<PathBuf>, &mut Window, &mut App) + Clone + 'static,
) -> E {
    let outer = run.clone();
    place
        .drag_over(move |style: StyleRefinement, _: &ExternalPaths, _, _| style.bg(veil(lit)))
        .drag_over(move |style: StyleRefinement, _: &Dragged, _, _| style.bg(veil(lit)))
        .on_drop(move |paths: &ExternalPaths, window, cx| {
            outer(paths.paths().to_vec(), window, cx);
        })
        .on_drop(move |dragged: &Dragged, window, cx| run(vec![dragged.whole()], window, cx))
}
