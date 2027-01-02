use gpui::{Div, Entity, div, prelude::*};
use stardust_texts::t;

use super::{act, widgets::*};
use crate::{model::Model, theme::*};

pub fn restart(model: &Entity<Model>, asks: bool, look: Look, can: bool) -> Div {
    let on = |run: fn(&mut Model)| {
        let model = model.clone();
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| act(&model, cx, run)
    };
    let row = div().flex_none().flex().items_center().gap_2();
    if !asks {
        let restart = button("restart", t!(service.restart), look, can);
        return row.child(restart.on_click(on(Model::ask_restart)));
    }
    let stop = Look::Solid(COLOR_SEMANTIC_FAULT);
    row.child(
        button("keep", t!(common.cancel), Look::Ghost, true).on_click(on(Model::keep_service)),
    )
    .child(
        button("stop-and-restart", t!(service.stop_and_restart), stop, can)
            .on_click(on(Model::restart_service)),
    )
}
