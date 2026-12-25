use gpui::{AnyElement, App, Div, Entity, div, prelude::*};
use stardust_core::{Job, NodeStatus};
use stardust_texts::t;

use super::{act, widgets::*};
use crate::{model::Model, theme::*};

pub fn discard_button(model: &Entity<Model>, wf: &Job, cx: &App) -> AnyElement {
    let m = model.read(cx);
    let (id, delivered) = (wf.id, m.delivery_of(wf.id).is_some());
    let sent = m.discarding(id);
    let enabled = m.online() && !sent;
    let label = match delivered {
        _ if sent => t!(discard.sending),
        true => t!(discard.remove),
        false => t!(discard.ask),
    };
    let model = model.clone();
    button(("discard", id.0), label, Look::Ghost, enabled)
        .on_click(move |ev, _, cx| {
            cx.stop_propagation();
            if enabled && ev.click_count() == 1 {
                act(&model, cx, |m| if delivered { m.discard(id) } else { m.confirm_discard(id) });
            }
        })
        .into_any_element()
}

pub fn discard_confirmation(model: &Entity<Model>, wf: &Job, cx: &App) -> Option<Div> {
    let m = model.read(cx);
    if m.confirming != Some(wf.id) {
        return None;
    }
    let (id, online) = (wf.id, m.online());
    let running = wf.nodes.iter().any(|n| n.status == NodeStatus::Running);
    let text = match running {
        true => t!(discard.stops),
        false => t!(discard.loses),
    };
    let (keep, discard) = (model.clone(), model.clone());
    let row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().min_w_0().child(text))
        .child(
            button("keep", t!(common.keep), Look::Soft, true)
                .on_click(move |_, _, cx| act(&keep, cx, Model::keep)),
        )
        .child(
            button("discard", t!(discard.confirm), Look::Solid(COLOR_SEMANTIC_FAULT), online)
                .on_click(move |ev, _, cx| {
                    if online && ev.click_count() == 1 {
                        act(&discard, cx, |m| m.discard(id));
                    }
                }),
        );
    Some(row)
}
