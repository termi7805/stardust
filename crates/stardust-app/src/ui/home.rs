//! Portada. No lee el modelo: aquí no aparece nada del trabajo en curso.

use gpui::{
    Action, Context, Div, FontWeight, Stateful, Window, div, prelude::*, px, relative, svg,
};

use super::{NewSession, OpenPalette, ShowWork};
use crate::theme::*;

const STARS: u32 = 70;

pub struct Home;

/// Cielo fijo: sin animación, la portada no gasta nada mientras está quieta.
fn sky() -> impl Iterator<Item = Div> {
    // Generador congruencial: siempre las mismas estrellas, repartidas sin patrón visible.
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

fn entry(label: &'static str, keys: &'static str, action: impl Action) -> Stateful<Div> {
    div()
        .id(label)
        .tab_index(0)
        .aria_label(label)
        .h(px(38.))
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .hover(|s| s.bg(COLOR_SURFACE_HOVER))
        .cursor_pointer()
        .text_size(TITLE)
        .child(label)
        .child(div().text_size(TEXT).text_color(COLOR_SYNTAX_COMMENT).child(keys))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(COLOR_SURFACE_VOID)
            .children(sky())
            .child(svg().path("dust").size(px(56.)).text_color(COLOR_ACCENT_CERENKOV))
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
                    .w(px(300.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(entry("Nueva sesión", "Ctrl N", NewSession))
                    .child(entry("Trabajo", "Ctrl T", ShowWork))
                    .child(entry("Buscar", "Ctrl K", OpenPalette)),
            )
    }
}
