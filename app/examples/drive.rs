use std::{
    io, thread,
    time::{Duration, Instant},
};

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
    stardust_app::run_with(move |_, cx| {
        cx.spawn(async move |cx| {
            let mut at = 0;
            while let Ok(line) = rx.recv().await {
                match line.strip_prefix("window ").and_then(|n| n.parse().ok()) {
                    Some(n) => at = n,
                    None => cx.update(|cx| {
                        let open = cx.windows().len();
                        match cx.windows().get(at) {
                            Some(on) => drop(on.update(cx, |_, window, cx| run(&line, window, cx))),
                            None => eprintln!("no hay ventana {at}: {open} abiertas"),
                        }
                    }),
                }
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
        ("right", &[x, y]) => {
            window.dispatch_event(moved(x, y, None), cx);
            for event in [down(x, y, 1), up(x, y, 1)] {
                window.dispatch_event(right(event), cx);
            }
        }
        ("double", &[x, y]) => {
            press(x, y, 1, window, cx);
            press(x, y, 2, window, cx);
        }
        ("triple", &[x, y]) => (1..=3).for_each(|times| press(x, y, times, window, cx)),
        ("drag" | "hold", &[x, y, x2, y2]) => {
            window.dispatch_event(down(x, y, 1), cx);
            for i in 1..=10 {
                let t = i as f32 / 10.;
                let at = (x + (x2 - x) * t, y + (y2 - y) * t);
                window.dispatch_event(moved(at.0, at.1, Some(MouseButton::Left)), cx);
            }
            if order == "drag" {
                window.dispatch_event(up(x2, y2, 1), cx);
            }
        }
        ("release", &[x, y]) => drop(window.dispatch_event(up(x, y, 1), cx)),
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
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            }
            Err(e) => eprintln!("{e}"),
        },
        ("type", _) => {
            let start = Instant::now();
            for c in rest.chars() {
                let key = if c == ' ' { "space".into() } else { c.to_string() };
                let key = Keystroke { key, key_char: Some(c.into()), ..Default::default() };
                window.dispatch_keystroke(key, cx);
            }
            eprintln!("{:?} por tecla", start.elapsed() / rest.chars().count().max(1) as u32);
        }
        ("size", &[w, h]) => window.resize(size(px(w), px(h))),
        ("action", _) => match cx.build_action(rest, None) {
            Ok(action) => window.dispatch_action(action, cx),
            Err(e) => eprintln!("{e}"),
        },
        ("front", _) => window.activate_window(),
        ("bounds", _) => eprintln!("{:?} {}", window.window_bounds(), window.is_window_active()),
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

fn right(event: PlatformInput) -> PlatformInput {
    let button = MouseButton::Right;
    match event {
        PlatformInput::MouseDown(event) => {
            PlatformInput::MouseDown(MouseDownEvent { button, ..event })
        }
        PlatformInput::MouseUp(event) => PlatformInput::MouseUp(MouseUpEvent { button, ..event }),
        other => other,
    }
}

fn moved(x: f32, y: f32, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button,
        modifiers: Modifiers::default(),
    })
}
