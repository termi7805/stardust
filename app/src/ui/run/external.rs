use gpui::{AnyElement, Context, Div, ElementId, Stateful, div, prelude::*, px};
use stardust_core::run::{Order, Run};
use stardust_texts::t;

use super::{RunView, Title};
use crate::{
    model::Tab,
    text::{NAME_CHARS, ago, clean},
    theme::*,
    ui::{
        act,
        external::{look, origin, status_color, step_name},
        widgets::*,
    },
};

impl RunView {
    pub(super) fn external_header(&self, cx: &mut Context<Self>) -> Option<Title> {
        let (id, run) = self.model.read(cx).external_shown()?;
        let run = run.clone();
        let (label, color) = look(&run);
        let since = muted().flex_none().text_size(SMALL).child(ago(run.created_at()));
        let under = div().flex().items_center().gap_2().child(origin(&run)).child(since);
        let state = badge(label, color).text_size(SMALL).into_any_element();
        let actions = self.external_actions(id, &run, cx);
        Some((clean(run.title(), NAME_CHARS), Some(under.into_any_element()), Some(state), actions))
    }

    fn external_actions(&self, id: u32, run: &Run, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let model = self.model.read(cx);
        let online = model.online();
        let cancels = model.can(run.id()).cancel && run.closed_at().is_none();
        let sure = self.removing == Some(id) || !run.connected();
        let label = match self.removing == Some(id) && run.connected() {
            true => t!(external.remove_connected),
            false => t!(external.remove),
        };
        let remove = button("remove-external", label, Look::Ghost, online).on_click(cx.listener(
            move |this, _, _, cx| {
                if !online {
                    return;
                }
                if sure {
                    this.removing = None;
                    act(&this.model, cx, |m| m.remove_external(id));
                } else {
                    this.removing = Some(id);
                }
                cx.notify();
            },
        ));
        let model = self.model.clone();
        let cancel = cancels.then(|| {
            button("cancel-external", t!(external.cancel), Look::Soft, online).on_click(
                move |ev, _, cx| {
                    if online && ev.click_count() == 1 {
                        act(&model, cx, |m| m.ask_outside(id, Order::Cancel));
                    }
                },
            )
        });
        let remove = remove.into_any_element();
        [remove].into_iter().chain(cancel.map(IntoElement::into_any_element)).collect()
    }

    fn external_steps(&self, run: &Run, cx: &mut Context<Self>) -> Stateful<Div> {
        let shown = self.model.read(cx).external_step().map(|step| step.info.id.clone());
        div()
            .id("external-steps")
            .flex_none()
            .px_5()
            .pb_2()
            .flex()
            .gap_1p5()
            .overflow_x_scroll()
            .children(run.steps().iter().enumerate().map(|(ix, step)| {
                let (model, id) = (self.model.clone(), step.info.id.clone());
                let here = shown.as_ref() == Some(&id);
                button(ElementId::from(("external-step", ix)), step_name(step), Look::Ghost, true)
                    .flex_none()
                    .max_w(px(240.))
                    .when(here, |b| b.bg(veil(0.13)).text_color(COLOR_TEXT_PRIMARY))
                    .child(dot(status_color(step.status())))
                    .on_click(move |_, _, cx| {
                        act(&model, cx, |m| m.choose_external_step(id.clone()));
                    })
            }))
    }

    pub(super) fn external_page(&self, tab: Tab, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, run) = self.model.read(cx).external_shown()?;
        let run = run.clone();
        if tab == Tab::Graph {
            return Some(self.dag.clone().into_any_element());
        }
        let talk = match self.model.read(cx).outside() {
            Some(_) => div().child(self.conversation.clone()),
            None if run.steps().is_empty() => div().child(placeholder(t!(external.no_steps))),
            None => div().child(placeholder(t!(external.silent))),
        };
        let column = div().size_full().flex().flex_col();
        let column = column.when(run.steps().len() > 1, |d| d.child(self.external_steps(&run, cx)));
        let column = column.child(talk.flex_1().min_h_0()).child(self.foot.clone());
        Some(column.into_any_element())
    }
}
