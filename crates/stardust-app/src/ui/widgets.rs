//! Piezas pequeñas compartidas.

use gpui::{
    Bounds, Div, ElementId, FontWeight, PathBuilder, Pixels, Point, Rgba, SharedString, Stateful,
    Window, div, point, prelude::*, px, svg,
};
use stardust_core::{Role, Session, SessionStatus};

use crate::theme::*;

pub enum Look {
    /// Acción principal, con ese color de fondo.
    Solid(Rgba),
    Outline,
    Ghost,
}

/// Botón accesible con teclado. Desactivado se atenúa; quien lo usa decide no actuar.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    enabled: bool,
) -> Stateful<Div> {
    let label = label.into();
    let base = div()
        .id(id)
        .flex_none()
        .h(px(26.))
        .px_2p5()
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(RADIUS_BADGE))
        .border_1()
        .whitespace_nowrap()
        .aria_label(label.clone())
        .when(!label.is_empty(), |b| b.child(label));
    let base = match look {
        Look::Solid(color) => base
            .bg(color)
            .border_color(color)
            .text_color(COLOR_TEXT_ON_ACCENT)
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |b| b.hover(|s| s.opacity(0.88))),
        Look::Outline => base
            .border_color(COLOR_BORDER_STRONG)
            .text_color(COLOR_TEXT_PRIMARY)
            .when(enabled, |b| b.hover(|s| s.bg(COLOR_SURFACE_HOVER))),
        Look::Ghost => base
            .border_color(gpui::transparent_black())
            .text_color(COLOR_TEXT_MUTED)
            .when(enabled, |b| b.hover(|s| s.bg(COLOR_SURFACE_HOVER))),
    };
    if enabled {
        base.cursor_pointer().tab_index(0).focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
    } else {
        base.opacity(0.45)
    }
}

pub fn glyph(name: &'static str, size: f32, color: Rgba) -> impl IntoElement {
    svg().path(name).flex_none().size(px(size)).text_color(color)
}

/// Aviso de un fallo: la primera línea lo dice y el resto lo detalla.
pub fn fault(text: &str) -> Div {
    let (title, detail) = text.trim().split_once('\n').unwrap_or((text.trim(), ""));
    let detail = detail.trim();
    let sign = div()
        .flex_none()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .bg(fade(COLOR_SEMANTIC_FAULT, 0.16))
        .child(glyph("alert", 17., COLOR_SEMANTIC_FAULT));
    let body = div()
        .flex_1()
        .min_w_0()
        .min_h(px(32.))
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .child(div().text_color(COLOR_TEXT_PRIMARY).child(title.to_owned()))
        .when(!detail.is_empty(), |d| {
            d.child(div().text_color(COLOR_TEXT_MUTED).text_size(TEXT).child(detail.to_owned()))
        });
    div()
        .p_3()
        .flex()
        .items_start()
        .gap_3()
        .rounded(px(12.))
        .border_1()
        .border_color(fade(COLOR_SEMANTIC_FAULT, 0.28))
        .bg(fade(COLOR_SEMANTIC_FAULT, 0.06))
        .child(sign)
        .child(body)
}

/// Aspa para quitar un aviso.
pub fn dismiss(id: &'static str) -> Stateful<Div> {
    button(id, "", Look::Ghost, true).aria_label("Cerrar").px_1().child(glyph(
        "close",
        14.,
        COLOR_TEXT_MUTED,
    ))
}

/// Etiqueta con borde del color indicado.
pub fn badge(label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded(px(RADIUS_BADGE))
        .border_1()
        .border_color(fade(color, 0.45))
        .bg(fade(color, 0.08))
        .text_color(color)
        .font_family(mono())
        .whitespace_nowrap()
        .child(label.into())
}

pub fn dot(color: Rgba) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(color)
}

pub fn icon(role: Role, color: Rgba, size: f32) -> impl IntoElement {
    svg().path(role_icon(role)).size(px(size)).flex_none().text_color(color)
}

/// Título de sección.
pub fn heading(label: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).text_color(COLOR_TEXT_MUTED).child(label.into())
}

/// Mensaje centrado para vistas sin contenido.
pub fn placeholder(text: impl Into<SharedString>) -> Div {
    div()
        .size_full()
        .p_6()
        .flex()
        .items_center()
        .justify_center()
        .text_color(COLOR_TEXT_MUTED)
        .child(text.into())
}

/// Cable Bézier entre dos puertos, en coordenadas relativas a `bounds`.
pub fn cable(
    bounds: Bounds<Pixels>,
    from: Point<Pixels>,
    to: Point<Pixels>,
    (width, color): (f32, Rgba),
    window: &mut Window,
) {
    let (from, to) = (bounds.origin + from, bounds.origin + to);
    let bend = ((to.x - from.x).abs() * 0.48).max(px(12.));
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(from);
    path.cubic_bezier_to(to, point(from.x + bend, from.y), point(to.x - bend, to.y));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Cómo está una sesión, dicho para la persona.
pub fn session_look(session: &Session) -> (&'static str, Rgba) {
    match session.status {
        SessionStatus::Waiting => ("Te toca", COLOR_SEMANTIC_VERIFIED),
        SessionStatus::Working => ("Trabajando", COLOR_SEMANTIC_RUNNING),
        SessionStatus::Delivering => ("Entregando", COLOR_SEMANTIC_RUNNING),
    }
}

pub fn muted() -> Div {
    div().text_color(COLOR_TEXT_MUTED)
}

/// Caja para contenido que viene de fuera: errores, resúmenes, órdenes.
pub fn boxed(border: Rgba) -> Div {
    div()
        .p_2p5()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(border)
        .bg(COLOR_SURFACE_VOID)
}

/// Pestaña de una fila.
pub fn tab(id: &'static str, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    button(id, label, Look::Ghost, true)
        .when(active, |b| b.bg(COLOR_SURFACE_ELEVATED).text_color(COLOR_TEXT_PRIMARY))
}
