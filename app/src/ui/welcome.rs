use gpui::{
    Action, Context, Div, Entity, FontWeight, Stateful, Window, div, prelude::*, px, relative,
};
use stardust_texts::t;

use super::{NewSession, OpenPalette, ShowHome, ShowWork, galaxy::Galaxy, titlebar, widgets::*};
use crate::theme::*;

const STARS: u32 = 70;

pub struct Welcome {
    galaxy: Entity<Galaxy>,
}

impl Welcome {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { galaxy: cx.new(|cx| Galaxy::new(window, cx)) }
    }
}

pub fn sky() -> impl Iterator<Item = Div> {
    let mut seed = 540_u32;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 / 65_536.
    };
    (0..STARS).map(move |_| {
        let (x, y, light) = (next(), next(), next());
        div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .size(px(if light > 0.85 { 2. } else { 1. }))
            .rounded_full()
            .bg(fade(COLOR_ACCENT_STARLIGHT, 0.12 + light * 0.4))
    })
}

fn entry(
    name: &'static str,
    label: &'static str,
    shortcut: &'static str,
    action: impl Action,
) -> Stateful<Div> {
    div()
        .id(label)
        .tab_index(0)
        .aria_label(label)
        .h(px(42.))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .hover(|s| s.bg(veil(0.06)))
        .active(|s| s.bg(veil(0.1)))
        .cursor_pointer()
        .text_size(TITLE)
        .child(glyph(name, 17., COLOR_TEXT_MUTED))
        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
        .child(keys(shortcut))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

impl Render for Welcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .children(sky())
            .child(self.galaxy.clone())
            .child(
                titlebar::bar(window, cx)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(LAYOUT_TITLEBAR_HEIGHT_PX))
                    .pl_2()
                    .children(titlebar::controls(window)),
            )
            .child(brand(56.))
            .child(
                div()
                    .mt_5()
                    .text_size(px(34.))
                    .line_height(px(42.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Stardust"),
            )
            .child(
                div()
                    .mt_10()
                    .w(px(320.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(entry("home", t!(nav.home), "Ctrl H", ShowHome))
                    .child(entry("plus", t!(nav.new_session), "Ctrl N", NewSession))
                    .child(entry("work", t!(nav.work), "Ctrl T", ShowWork))
                    .child(entry("search", t!(nav.search), "Ctrl K", OpenPalette)),
            )
    }
}
