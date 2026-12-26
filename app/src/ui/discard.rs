use gpui::{AnyElement, App, Entity, prelude::*};
use stardust_core::Job;
use stardust_texts::t;

use super::{act, widgets::*};
use crate::model::{Loss, Model};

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
                act(
                    &model,
                    cx,
                    |m| if delivered { m.discard(id) } else { m.ask(id, Loss::Discard) },
                );
            }
        })
        .into_any_element()
}
