use gpui::{
    App, BoxShadow, CursorStyle, Decorations, Div, MouseButton, ResizeEdge, Rgba, Stateful, Tiling,
    Window, black, div, prelude::*, px, svg,
};
use stardust_texts::t;

use super::CloseWindow;
use crate::theme::*;

const MARGIN: f32 = 10.;

fn tiling(window: &Window) -> Tiling {
    match window.window_decorations() {
        Decorations::Server => Tiling::tiled(),
        Decorations::Client { tiling } => tiling,
    }
}

pub fn inner_width(window: &Window) -> f32 {
    let Tiling { left, right, .. } = tiling(window);
    let free = [left, right].into_iter().filter(|tiled| !tiled).count();
    f32::from(window.viewport_size().width) - free as f32 * (MARGIN + 1.)
}

pub fn rounded(content: Div, window: &Window) -> Div {
    let Tiling { top, left, right, bottom } = tiling(window);
    let radius = px(RADIUS_NODE_CARD);
    content
        .when(!(top || left), |d| d.rounded_tl(radius))
        .when(!(top || right), |d| d.rounded_tr(radius))
        .when(!(bottom || left), |d| d.rounded_bl(radius))
        .when(!(bottom || right), |d| d.rounded_br(radius))
}

pub fn framed(content: Div, window: &mut Window) -> Div {
    let server = window.window_decorations() == Decorations::Server;
    window.set_client_inset(px(if server { 0. } else { MARGIN }));
    let tiled = tiling(window);
    let Tiling { top, left, right, bottom } = tiled;
    let margin = px(MARGIN);
    let shadow = BoxShadow::new(px(0.), px(1.), black().opacity(0.5)).blur_radius(margin / 2.);
    div()
        .relative()
        .size_full()
        .children(handles(tiled))
        .when(!top, |d| d.pt(margin))
        .when(!left, |d| d.pl(margin))
        .when(!right, |d| d.pr(margin))
        .when(!bottom, |d| d.pb(margin))
        .child(
            rounded(content, window)
                .occlude()
                .border_color(COLOR_BORDER_STRONG)
                .when(!top, |d| d.border_t_1())
                .when(!left, |d| d.border_l_1())
                .when(!right, |d| d.border_r_1())
                .when(!bottom, |d| d.border_b_1())
                .when(!tiled.is_tiled(), |d| d.shadow(vec![shadow])),
        )
}

fn handles(tiled: Tiling) -> impl Iterator<Item = Div> {
    use ResizeEdge::*;
    let Tiling { top, left, right, bottom } = tiled;
    let side = px(MARGIN);
    let corner = px(MARGIN * 2.);
    let at = || div().absolute();
    [
        (Top, top, at().top_0().left_0().w_full().h(side)),
        (Bottom, bottom, at().bottom_0().left_0().w_full().h(side)),
        (Left, left, at().top_0().left_0().h_full().w(side)),
        (Right, right, at().top_0().right_0().h_full().w(side)),
        (TopLeft, top || left, at().top_0().left_0().size(corner)),
        (TopRight, top || right, at().top_0().right_0().size(corner)),
        (BottomLeft, bottom || left, at().bottom_0().left_0().size(corner)),
        (BottomRight, bottom || right, at().bottom_0().right_0().size(corner)),
    ]
    .into_iter()
    .filter(|(_, tiled, _)| !tiled)
    .map(|(edge, _, area)| {
        let cursor = match edge {
            Top | Bottom => CursorStyle::ResizeUpDown,
            Left | Right => CursorStyle::ResizeLeftRight,
            TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
            TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        };
        area.occlude()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, _| window.start_window_resize(edge))
    })
}

pub fn bar(window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let held = window.use_keyed_state("held", cx, |_, _| false);
    let hold = |on: bool| {
        let held = held.clone();
        move |cx: &mut App| held.update(cx, |held, _| std::mem::replace(held, on))
    };
    let (press, release, leave, drag) = (hold(true), hold(false), hold(false), hold(false));
    div()
        .id("titlebar")
        .flex()
        .items_center()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            press(cx);
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            release(cx);
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            leave(cx);
        })
        .on_mouse_move(move |event, window, cx| {
            if drag(cx) && event.dragging() {
                window.start_window_move();
            }
        })
        .on_click(|event, window, _| {
            if event.click_count() == 2 {
                window.zoom_window();
            }
        })
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            if window.window_controls().window_menu {
                window.show_window_menu(event.position);
            }
        })
}

fn control(name: &'static str, label: &'static str, tone: Rgba) -> Stateful<Div> {
    div()
        .id(name)
        .group(name)
        .occlude()
        .tab_index(0)
        .aria_label(label)
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .hover(|s| s.bg(tone))
        .active(|s| s.opacity(0.78))
        .cursor_pointer()
        .child(
            svg()
                .path(name)
                .size(px(16.))
                .text_color(COLOR_TEXT_MUTED)
                .group_hover(name, |s| s.text_color(COLOR_TEXT_PRIMARY)),
        )
}

pub fn controls(window: &Window) -> Option<Div> {
    if window.window_decorations() == Decorations::Server {
        return None;
    }
    let can = window.window_controls();
    let soft = fade(COLOR_BORDER_STRONG, 0.8);
    let (zoom, zoom_label) = if window.is_maximized() {
        ("restore", t!(window.restore))
    } else {
        ("maximize", t!(window.maximize))
    };
    Some(
        div()
            .flex_none()
            .flex()
            .gap_1()
            .child(control("close", t!(window.close), fade(COLOR_SEMANTIC_FAULT, 0.7)).on_click(
                |_, window, cx| {
                    window.dispatch_action(Box::new(CloseWindow), cx);
                },
            ))
            .when(can.minimize, |d| {
                d.child(
                    control("minimize", t!(window.minimize), soft)
                        .on_click(|_, window, _| window.minimize_window()),
                )
            })
            .when(can.maximize, |d| {
                d.child(
                    control(zoom, zoom_label, soft).on_click(|_, window, _| window.zoom_window()),
                )
            }),
    )
}
