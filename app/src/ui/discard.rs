//! Descartar un job: el botón y su confirmación, iguales en Trabajo y en el detalle.

use gpui::{AnyElement, App, Div, Entity, div, prelude::*};
use stardust_core::{NodeStatus, Workflow};

use super::{act, widgets::*};
use crate::{model::Model, theme::*};

/// Pide confirmación, salvo si el job ya se entregó: entonces no se pierde nada.
pub fn discard_button(model: &Entity<Model>, wf: &Workflow, cx: &App) -> AnyElement {
    let (id, delivered) = (wf.id, wf.delivered.is_some());
    let m = model.read(cx);
    let sent = m.discarding(id);
    let enabled = m.online() && !sent;
    let label = match delivered {
        _ if sent => "Descartando…",
        true => "Quitar",
        false => "Descartar…",
    };
    let model = model.clone();
    button(("discard", id.0), label, Look::Ghost, enabled)
        .on_click(move |ev, _, cx| {
            // Sin esto, en una lista se abriría la fila.
            cx.stop_propagation();
            // Al quitar una fila, el segundo clic de un doble clic caería en la siguiente.
            if enabled && ev.click_count() == 1 {
                act(&model, cx, |m| if delivered { m.discard(id) } else { m.confirm_discard(id) });
            }
        })
        .into_any_element()
}

/// Qué se pierde y los botones para decidir, si se ha pedido descartar este job.
pub fn discard_confirmation(model: &Entity<Model>, wf: &Workflow, cx: &App) -> Option<Div> {
    let m = model.read(cx);
    if m.confirming != Some(wf.id) {
        return None;
    }
    let (id, online) = (wf.id, m.online());
    let running = wf.nodes.iter().any(|n| n.status == NodeStatus::Running);
    let text = match running {
        true => "Se detendrá y se perderán los cambios no entregados.",
        false => "Se perderán los cambios no entregados.",
    };
    let (keep, discard) = (model.clone(), model.clone());
    let row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().min_w_0().child(text))
        .child(
            button("keep", "Conservar", Look::Soft, true)
                .on_click(move |_, _, cx| act(&keep, cx, Model::keep)),
        )
        .child(
            button("discard", "Descartar el job", Look::Solid(COLOR_SEMANTIC_FAULT), online)
                .on_click(move |ev, _, cx| {
                    if online && ev.click_count() == 1 {
                        act(&discard, cx, |m| m.discard(id));
                    }
                }),
        );
    Some(row)
}
