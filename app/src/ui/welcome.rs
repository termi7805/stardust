//! Bienvenida, solo al abrir la app. No lee el modelo: aquí no aparece nada del trabajo en curso.

use gpui::{
    Action, Context, Div, FontWeight, Stateful, Window, div, prelude::*, px, relative, svg,
};

use super::{NewSession, OpenPalette, ShowHome, ShowWork, widgets::*};
use crate::theme::*;

const STARS: u32 = 70;

pub struct Welcome;

/// Cielo fijo: sin animación, la portada no gasta nada mientras está quieta.
pub fn sky() -> impl Iterator<Item = Div> {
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
                    .w(px(320.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(entry("home", "Home", "Ctrl H", ShowHome))
                    .child(entry("plus", "Nueva sesión", "Ctrl N", NewSession))
                    .child(entry("work", "Trabajo", "Ctrl T", ShowWork))
                    .child(entry("search", "Buscar", "Ctrl K", OpenPalette)),
            )
    }
}
