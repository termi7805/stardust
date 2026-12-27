use gpui::{
    App, BoxShadow, CursorStyle, Decorations, Div, FontWeight, MouseButton, OperatingSystem,
    ResizeEdge, Stateful, Tiling, Window, WindowButton, WindowControlArea, black, div, prelude::*,
    svg,
};
use stardust_texts::t;

use super::{CloseWindow, widgets::brand};
use crate::theme::*;

const MARGIN: f32 = 10.;
const PAD: f32 = 16.;
const CAPTION: f32 = 46.;
const TRAFFIC_LIGHTS: f32 = 60.;

fn tiling(window: &Window) -> Tiling {
    match window.window_decorations() {
        Decorations::Server => Tiling::tiled(),
        Decorations::Client { tiling } => tiling,
    }
}

pub fn inner_width(window: &Window) -> f32 {
    let Tiling { left, right, .. } = tiling(window);
    let free = [left, right].into_iter().filter(|tiled| !tiled).count();
    units(window.viewport_size().width - gpui::px(free as f32 * (MARGIN + 1.)))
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
    window.set_client_inset(gpui::px(if server { 0. } else { MARGIN }));
    window.set_rem_size(px(REM));
    let tiled = tiling(window);
    let Tiling { top, left, right, bottom } = tiled;
    let margin = gpui::px(MARGIN);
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
    let side = gpui::px(MARGIN);
    let corner = gpui::px(MARGIN * 2.);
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

pub fn signature() -> Div {
    let name = div().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child("Stardust");
    div().flex_none().flex().items_center().gap_3().child(brand(24.)).child(name)
}

pub fn title(place: &str) -> String {
    if place.is_empty() { "Stardust".into() } else { format!("{place} — Stardust") }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

pub fn bar(window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let bar = div().id("titlebar").px_4().flex().items_center();
    let is_mac = match cx.platform_info().os {
        OperatingSystem::Windows => return bar.window_control_area(WindowControlArea::Drag),
        os => os == OperatingSystem::Mac,
    };
    let held = window.use_keyed_state("held", cx, |_, _| false);
    let hold = |on: bool| {
        let held = held.clone();
        move |cx: &mut App| held.update(cx, |held, _| std::mem::replace(held, on))
    };
    let (press, release, leave, drag) = (hold(true), hold(false), hold(false), hold(false));
    bar.on_mouse_down(MouseButton::Left, move |_, _, cx| {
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
    .on_click(move |event, window, _| {
        if event.click_count() == 2 {
            match is_mac {
                true => window.titlebar_double_click(),
                false => window.zoom_window(),
            }
        }
    })
    .on_mouse_down(MouseButton::Right, |event, window, _| {
        if window.window_controls().window_menu {
            window.show_window_menu(event.position);
        }
    })
}

pub fn controls(side: Side, window: &Window, cx: &App) -> Option<Div> {
    use WindowButton::{Close, Maximize, Minimize};
    match cx.platform_info().os {
        OperatingSystem::Mac => {
            let shown = side == Side::Left && !window.is_fullscreen();
            shown.then(|| div().flex_none().w(gpui::px(TRAFFIC_LIGHTS)))
        }
        OperatingSystem::Windows => (side == Side::Right).then(|| {
            let buttons = [Minimize, Maximize, Close].map(|button| caption(button, window));
            div().flex_none().mr(px(-PAD)).flex().children(buttons)
        }),
        _ if window.window_decorations() == Decorations::Server => None,
        _ => {
            let (layout, can) = (cx.button_layout()?, window.window_controls());
            let buttons = if side == Side::Left { layout.left } else { layout.right };
            let buttons = buttons.into_iter().flatten().filter(|button| match button {
                Minimize => can.minimize,
                Maximize => can.maximize,
                Close => true,
            });
            let row = div().flex_none().flex().gap_1();
            let row = match side {
                Side::Left => row.ml(px(-PAD / 2.)),
                Side::Right => row.mr(px(-PAD / 2.)),
            };
            Some(row.children(buttons.map(|button| {
                control(button, window)
                    .size(px(30.))
                    .rounded(px(RADIUS_PANEL_CONTROL))
                    .on_click(move |_, window, cx| press(button, window, cx))
            })))
        }
    }
}

fn caption(button: WindowButton, window: &Window) -> Stateful<Div> {
    control(button, window)
        .w(px(CAPTION))
        .h(px(LAYOUT_TITLEBAR_HEIGHT_PX))
        .window_control_area(match button {
            WindowButton::Minimize => WindowControlArea::Min,
            WindowButton::Maximize => WindowControlArea::Max,
            WindowButton::Close => WindowControlArea::Close,
        })
        .on_click(move |event, window, cx| {
            if event.is_keyboard() {
                press(button, window, cx);
            }
        })
}

fn press(button: WindowButton, window: &mut Window, cx: &mut App) {
    match button {
        WindowButton::Minimize => window.minimize_window(),
        WindowButton::Maximize => window.zoom_window(),
        WindowButton::Close => window.dispatch_action(Box::new(CloseWindow), cx),
    }
}

fn control(button: WindowButton, window: &Window) -> Stateful<Div> {
    let (name, label) = match button {
        WindowButton::Minimize => ("minimize", t!(window.minimize)),
        WindowButton::Maximize if window.is_maximized() => ("restore", t!(window.restore)),
        WindowButton::Maximize => ("maximize", t!(window.maximize)),
        WindowButton::Close => ("close", t!(window.close)),
    };
    let tone = match button {
        WindowButton::Close => fade(COLOR_SEMANTIC_FAULT, 0.7),
        _ => fade(COLOR_BORDER_STRONG, 0.8),
    };
    div()
        .id(name)
        .group(name)
        .occlude()
        .tab_index(0)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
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

#[test]
fn every_window_says_whose_it_is() {
    assert_eq!(title("api · main"), "api · main — Stardust");
    assert_eq!(title(""), "Stardust");
}
