use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

use gpui::{
    Bounds, BoxShadow, Context, Corners, Pixels, Point, Rgba, Subscription, Task, Window, canvas,
    fill, point, prelude::*, px, size,
};

use crate::theme::*;

const TICK: Duration = Duration::from_millis(66);
const REVOLUTION: Duration = Duration::from_secs(240);
const STARS: usize = 620;
const ARMS: usize = 2;
const WINDING: f32 = 1.35 * PI;
const FLATTENING: f32 = 0.46;
const TILT: f32 = -0.38;
const PALE: Rgba = Rgba { r: 0.81, g: 0.91, b: 1., a: 1. };
const DEEP: Rgba = Rgba { r: 0.36, g: 0.42, b: 1., a: 1. };

#[derive(Clone, Copy, Debug)]
struct Star {
    radius: f32,
    angle: f32,
    size: f32,
    light: f32,
    tone: Rgba,
}

fn blend(from: Rgba, to: Rgba, share: f32) -> Rgba {
    let mix = |a: f32, b: f32| a + (b - a) * share;
    Rgba { r: mix(from.r, to.r), g: mix(from.g, to.g), b: mix(from.b, to.b), a: 1. }
}

fn stars() -> Vec<Star> {
    let mut seed = 77_u32;
    let mut roll = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 / 65_536.
    };
    (0..STARS)
        .map(|ix| {
            let radius = roll().powf(0.75);
            let arm = (ix % ARMS) as f32 * TAU / ARMS as f32;
            let spread = (roll() - 0.5) * (roll() + 0.25) * (1.7 - radius);
            let tone = match radius {
                r if r < 0.4 => blend(PALE, COLOR_ACCENT_CERENKOV, r / 0.4),
                r => blend(COLOR_ACCENT_CERENKOV, DEEP, (r - 0.4) / 0.6),
            };
            let bright = roll();
            Star {
                radius,
                angle: arm + radius.sqrt() * WINDING + spread,
                size: 1. + 1.6 * bright * bright,
                light: (0.25 + 0.65 * bright) * (1. - 0.75 * radius),
                tone,
            }
        })
        .collect()
}

fn place(star: &Star, turn: f32, reach: f32) -> Point<Pixels> {
    let (sin, cos) = (star.angle - turn * TAU).sin_cos();
    let (x, y) = (cos * star.radius * reach, sin * star.radius * reach * FLATTENING);
    let (tilt_sin, tilt_cos) = TILT.sin_cos();
    point(px(x * tilt_cos - y * tilt_sin), px(x * tilt_sin + y * tilt_cos))
}

fn paint(stars: &[Star], turn: f32, panel: Bounds<Pixels>, window: &mut Window) {
    let reach = f32::from(panel.size.width).min(f32::from(panel.size.height) * 1.5) * 0.52;
    let center = panel.center();
    let glow = |blur: f32, alpha: f32| {
        BoxShadow::new(px(0.), px(0.), fade(COLOR_ACCENT_CERENKOV, alpha).into())
            .blur_radius(px(blur))
    };
    let side = px(reach * 0.12);
    window.paint_drop_shadows(
        Bounds::centered_at(center, size(side, side)),
        Corners::all(side / 2.),
        &[glow(reach * 0.5, 0.16), glow(reach * 0.2, 0.12)],
    );
    for star in stars {
        let bounds = Bounds::centered_at(
            center + place(star, turn, reach),
            size(px(star.size), px(star.size)),
        );
        window
            .paint_quad(fill(bounds, fade(star.tone, star.light)).corner_radii(px(star.size / 2.)));
    }
}

pub struct Galaxy {
    stars: Vec<Star>,
    turn: f32,
    next: Option<Task<()>>,
    _active: Subscription,
}

impl Galaxy {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _active = cx.observe_window_activation(window, |_, _, cx| cx.notify());
        Self { stars: stars(), turn: 0., next: None, _active }
    }

    fn wait(&mut self, cx: &mut Context<Self>) {
        self.next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK).await;
            this.update(cx, |this, cx| {
                this.next = None;
                this.turn = (this.turn + TICK.div_duration_f32(REVOLUTION)).fract();
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for Galaxy {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.next.is_none() && window.is_window_active() && !cx.reduce_motion() {
            self.wait(cx);
        }
        let (stars, turn) = (self.stars.clone(), self.turn);
        canvas(|_, _, _| {}, move |panel, _, window, _| paint(&stars, turn, panel, window))
            .absolute()
            .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_turn_closes_and_no_star_leaves_the_disc() {
        for star in stars() {
            assert!((0. ..=1.).contains(&star.radius) && (0. ..=1.).contains(&star.light));
            for turn in [0., 0.3, 0.9] {
                let at = place(&star, turn, 100.);
                assert!(f32::from(at.x).hypot(f32::from(at.y)) <= 100.01, "{star:?}");
            }
            let (start, end) = (place(&star, 0., 100.), place(&star, 1., 100.));
            assert!(f32::from(start.x - end.x).abs() < 0.01, "{star:?}");
        }
    }
}
