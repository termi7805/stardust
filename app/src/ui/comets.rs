use std::time::{Duration, Instant};

use gpui::{
    Background, Bounds, BoxShadow, Context, Corners, Entity, PathBuilder, Pixels, Point, Rgba,
    Size, Subscription, Task, Window, canvas, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};

use crate::{
    model::{Changes, Model, View},
    text::now_ms,
    theme::*,
};

const TONES: [Rgba; 5] = [
    COLOR_ACCENT_CERENKOV,
    Rgba { r: 0.55, g: 0.82, b: 1., a: 1. },
    Rgba { r: 0.25, g: 0.52, b: 1., a: 1. },
    Rgba { r: 0.20, g: 0.72, b: 1., a: 1. },
    Rgba { r: 0.50, g: 0.56, b: 1., a: 1. },
];
const FIRST: Duration = Duration::from_millis(1200);
const PAIRS: f32 = 0.25;
const GRAINS: usize = 14;
const LIGHT: f32 = 0.85;

struct Dice(u32);

impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) as f32 / 65_536.
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.roll()
    }

    fn pause(&mut self) -> Duration {
        Duration::from_secs_f32(self.between(3., 7.))
    }
}

#[derive(Clone, Copy, Debug)]
struct Comet {
    start: (f32, f32),
    slope: f32,
    reach: f32,
    tail: f32,
    width: f32,
    seconds: f32,
    tone: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    head: Point<Pixels>,
    travelled: f32,
    tail: f32,
    light: f32,
}

#[derive(Clone, Copy, Debug)]
struct Grain {
    travelled: f32,
    side: f32,
    size: f32,
    light: f32,
}

impl Comet {
    fn new(dice: &mut Dice) -> Self {
        let scale = dice.roll();
        Self {
            start: (dice.between(0.3, 1.1), dice.between(-0.08, 0.35)),
            slope: dice.between(0.42, 0.72),
            reach: dice.between(0.45, 0.75),
            tail: 110. + 150. * scale,
            width: 1.6 + 1.6 * scale,
            seconds: dice.between(1.3, 2.4),
            tone: TONES[(dice.roll() * TONES.len() as f32) as usize],
        }
    }

    fn along(&self) -> Point<f32> {
        point(-self.slope.cos(), self.slope.sin())
    }

    fn at(&self, panel: Size<Pixels>, travelled: f32) -> Point<Pixels> {
        let along = self.along();
        point(
            panel.width * self.start.0 + px(along.x * travelled),
            panel.height * self.start.1 + px(along.y * travelled),
        )
    }

    fn dust(&self, pose: &Pose) -> impl Iterator<Item = Grain> + use<> {
        let (travelled, light, width) = (pose.travelled, pose.light, self.width);
        let length = self.tail * 1.5;
        let step = length / GRAINS as f32;
        let oldest = ((travelled - length) / step).ceil().max(0.) as usize;
        let newest = (travelled / step) as usize;
        (oldest..=newest).map(move |ix| {
            let scatter = |seed: usize| ((ix * seed + 17) % 101) as f32 / 101.;
            let place = ix as f32 * step;
            Grain {
                travelled: place,
                side: (scatter(37) - 0.5) * width * 5.,
                size: 1. + 1.2 * scatter(59),
                light: light * (1. - (travelled - place) / length) * (0.3 + 0.5 * scatter(71)),
            }
        })
    }

    fn pose(&self, panel: Size<Pixels>, seconds: f32) -> Option<Pose> {
        let progress = seconds / self.seconds;
        if !(0. ..1.).contains(&progress) {
            return None;
        }
        let travelled = f32::from(panel.width) * self.reach * progress;
        Some(Pose {
            head: self.at(panel, travelled),
            travelled,
            tail: self.tail.min(travelled),
            light: LIGHT * (progress / 0.15).min((1. - progress) / 0.4).min(1.),
        })
    }
}

fn streak(pose: &Pose, along: Point<f32>, half: f32, tail: f32, color: Background, w: &mut Window) {
    let to = |back: f32, side: f32| {
        pose.head + point(px(along.x * back - along.y * side), px(along.y * back + along.x * side))
    };
    let mut path = PathBuilder::fill();
    path.move_to(to(-tail, 0.));
    path.line_to(to(0., half));
    path.curve_to(to(half * 1.4, 0.), to(half * 1.4, half));
    path.curve_to(to(0., -half), to(half * 1.4, -half));
    path.close();
    if let Ok(path) = path.build() {
        w.paint_path(path, color);
    }
}

fn paint(comet: &Comet, pose: &Pose, panel: Bounds<Pixels>, window: &mut Window) {
    let along = comet.along();
    let pose = Pose { head: panel.origin + pose.head, ..*pose };
    let fading = |from: Rgba| {
        linear_gradient(
            90.,
            linear_color_stop(from, 0.),
            linear_color_stop(fade(comet.tone, 0.), 1.),
        )
    };
    let spot =
        |center: Point<Pixels>, side: f32| Bounds::centered_at(center, size(px(side), px(side)));
    let glow = |blur: f32, alpha: f32| {
        BoxShadow::new(px(0.), px(0.), fade(comet.tone, alpha * pose.light).into())
            .blur_radius(px(blur))
    };
    let half = comet.width / 2.;
    window.paint_drop_shadows(
        spot(pose.head, comet.width * 2.),
        Corners::all(px(comet.width)),
        &[glow(comet.width * 6., 0.45), glow(comet.width * 2.5, 0.6)],
    );
    let haze = fading(fade(comet.tone, 0.35 * pose.light));
    streak(&pose, along, half * 2.4, pose.tail, haze, window);
    streak(&pose, along, half, pose.tail, fading(fade(comet.tone, pose.light)), window);
    let core = fading(fade(COLOR_ACCENT_STARLIGHT, pose.light));
    streak(&pose, along, half, pose.tail * 0.3, core, window);
    for grain in comet.dust(&pose) {
        let bounds = spot(panel.origin + comet.at(panel.size, grain.travelled), grain.size)
            + point(px(-along.y * grain.side), px(along.x * grain.side));
        let color = fade(comet.tone, grain.light);
        window.paint_quad(fill(bounds, color).corner_radii(px(grain.size / 2.)));
    }
}

pub struct Comets {
    model: Entity<Model>,
    dice: Dice,
    flying: Vec<(Instant, Comet)>,
    next: Option<Task<()>>,
    _active: Subscription,
}

impl Comets {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe_in(&model, window, |this, _, changes, window, cx| {
            if changes.intersects(Changes::VIEW) {
                this.follow(window, cx);
            }
        })
        .detach();
        let _active = cx.observe_window_activation(window, Self::follow);
        let dice = Dice(now_ms() as u32);
        let mut comets = Self { model, dice, flying: Vec::new(), next: None, _active };
        comets.follow(window, cx);
        comets
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).view != View::Home || !window.is_window_active() {
            self.next = None;
            self.flying.clear();
            cx.notify();
        } else if self.next.is_none() {
            self.wait(FIRST, cx);
        }
    }

    fn wait(&mut self, pause: Duration, cx: &mut Context<Self>) {
        self.next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            this.update(cx, Self::launch).ok();
        }));
    }

    fn launch(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.settle(now);
        if !cx.reduce_motion() {
            self.flying.push((now, Comet::new(&mut self.dice)));
            if self.dice.roll() < PAIRS {
                let later = Duration::from_secs_f32(self.dice.between(0.2, 0.7));
                self.flying.push((now + later, Comet::new(&mut self.dice)));
            }
            cx.notify();
        }
        let pause = self.dice.pause();
        self.wait(pause, cx);
    }

    fn settle(&mut self, now: Instant) {
        self.flying.retain(|(start, comet)| {
            now.saturating_duration_since(*start).as_secs_f32() < comet.seconds
        });
    }
}

impl Render for Comets {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.settle(now);
        if cx.reduce_motion() {
            self.flying.clear();
        }
        if !self.flying.is_empty() {
            window.request_animation_frame();
        }
        let flying = self.flying.clone();
        canvas(
            |_, _, _| {},
            move |panel, _, window, _| {
                for (start, comet) in &flying {
                    let pose = now
                        .checked_duration_since(*start)
                        .and_then(|flown| comet.pose(panel.size, flown.as_secs_f32()));
                    if let Some(pose) = pose {
                        paint(comet, &pose, panel, window);
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: Size<Pixels> = Size { width: px(1000.), height: px(800.) };

    #[test]
    fn comets_fall_leftwards_and_fade_at_both_ends() {
        let mut dice = Dice(7);
        for _ in 0..200 {
            let comet = Comet::new(&mut dice);
            let pose = |share: f32| comet.pose(PANEL, comet.seconds * share).unwrap();
            let (first, middle, last) = (pose(0.), pose(0.5), pose(0.99));
            assert!(first.head.x > middle.head.x && middle.head.x > last.head.x, "{comet:?}");
            assert!(first.head.y < middle.head.y && middle.head.y < last.head.y, "{comet:?}");
            assert_eq!((first.light, first.tail, middle.light), (0., 0., LIGHT));
            assert!(last.light < 0.05, "{last:?}");
            assert_eq!(comet.pose(PANEL, comet.seconds), None);
        }
    }

    #[test]
    fn dust_stays_put_behind_the_head_and_dies_out() {
        let comet = Comet::new(&mut Dice(7));
        let pose = comet.pose(PANEL, comet.seconds * 0.5).unwrap();
        let later = comet.pose(PANEL, comet.seconds * 0.5 + 0.02).unwrap();
        let (old, new): (Vec<_>, Vec<_>) =
            (comet.dust(&pose).collect(), comet.dust(&later).collect());
        assert!(!old.is_empty() && old.len() <= GRAINS + 1);
        assert!(old.iter().all(|g| g.travelled <= pose.travelled && g.light <= pose.light));
        let kept = old.iter().filter_map(|a| Some((a, new.iter().find(|b| b.side == a.side)?)));
        assert!(kept.clone().count() > 0);
        assert!(kept.clone().all(|(a, b)| a.travelled == b.travelled && b.light <= a.light));
    }

    #[test]
    fn pauses_last_a_few_seconds() {
        let mut dice = Dice(7);
        assert!((0..200).all(|_| (3. ..=7.).contains(&dice.pause().as_secs_f32())));
    }
}
