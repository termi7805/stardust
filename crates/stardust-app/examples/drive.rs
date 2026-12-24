//! La app real, manejada desde la entrada estándar para probarla sin tocar el ratón de la sesión.
//!
//! Órdenes, una por línea: `click X Y`, `double X Y`, `drag X Y X2 Y2`, `scroll X Y DY`,
//! `key ctrl-k`, `type texto`, `size W H` y `quit`.

use std::{io, thread, time::Duration};

use gpui::{
    App, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, Window, point, px, size,
};

fn main() -> anyhow::Result<()> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if tx.send_blocking(line).is_err() {
                break;
            }
        }
    });
    stardust_app::run_with(move |window, cx| {
        window
            .spawn(cx, async move |cx| {
                while let Ok(line) = rx.recv().await {
                    if cx.update(|window, cx| run(&line, window, cx)).is_err() {
                        break;
                    }
                    // Deja pintar, para que la orden siguiente vea el resultado de esta.
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                }
            })
            .detach();
    })
}

fn run(line: &str, window: &mut Window, cx: &mut App) {
    let (order, rest) = line.split_once(' ').unwrap_or((line, ""));
    let n: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
    match (order, &n[..]) {
        ("click", &[x, y]) => press(x, y, 1, window, cx),
        ("double", &[x, y]) => {
            press(x, y, 1, window, cx);
            press(x, y, 2, window, cx);
        }
        ("drag", &[x, y, x2, y2]) => {
            window.dispatch_event(down(x, y, 1), cx);
            for i in 1..=10 {
                let t = i as f32 / 10.;
                let at = (x + (x2 - x) * t, y + (y2 - y) * t);
                window.dispatch_event(moved(at.0, at.1, Some(MouseButton::Left)), cx);
            }
            window.dispatch_event(up(x2, y2, 1), cx);
        }
        ("scroll", &[x, y, dy]) => {
            window.dispatch_event(moved(x, y, None), cx);
            let event = ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            };
            window.dispatch_event(PlatformInput::Scroll(event), cx);
        }
        ("key", _) => match Keystroke::parse_with_os(rest, cx.platform_info().os) {
            Ok(keystroke) => {
                window.dispatch_keystroke(keystroke.clone(), cx);
                // Los botones enfocados actúan al soltar la tecla.
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            }
            Err(e) => eprintln!("{e}"),
        },
        ("type", _) => {
            for c in rest.chars() {
                let key = if c == ' ' { "space".into() } else { c.to_string() };
                let key = Keystroke { key, key_char: Some(c.into()), ..Default::default() };
                window.dispatch_keystroke(key, cx);
            }
        }
        ("size", &[w, h]) => window.resize(size(px(w), px(h))),
        ("quit", _) => cx.quit(),
        _ => eprintln!("orden desconocida: {line}"),
    }
}

fn press(x: f32, y: f32, click_count: usize, window: &mut Window, cx: &mut App) {
    window.dispatch_event(moved(x, y, None), cx);
    window.dispatch_event(down(x, y, click_count), cx);
    window.dispatch_event(up(x, y, click_count), cx);
}

fn down(x: f32, y: f32, click_count: usize) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count,
        first_mouse: false,
    })
}

fn up(x: f32, y: f32, click_count: usize) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count,
    })
}

fn moved(x: f32, y: f32, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button,
        modifiers: Modifiers::default(),
    })
}
