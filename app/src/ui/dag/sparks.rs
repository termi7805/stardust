use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Context, Pixels, Rgba, ScrollHandle, Subscription, Task, TransformationMatrix,
    Window, canvas, fill, percentage, point, prelude::*, px, size,
};

use super::seen;
use crate::{
    route::{Rect, Spot, along, around_path, length},
    theme::*,
};

const TICK: Duration = Duration::from_millis(40);
const SPEED: f32 = 70.;
const EVERY: f32 = 150.;
const TAIL: usize = 6;
const STEP: f32 = 9.;
const TURN: f32 = 1.25;

pub struct Stream {
    path: Vec<Spot>,
    room: Rect,
    long: f32,
}

impl Stream {
    pub fn new(path: Vec<Spot>) -> Self {
        let (long, room) = (length(&path), around_path(&path));
        Self { path, room, long }
    }

    fn grains(&self, seconds: f32) -> impl Iterator<Item = (Spot, f32)> + '_ {
        let whole = self.long + TAIL as f32 * STEP;
        let trains = (whole / EVERY).ceil().max(1.);
        let cycle = trains * EVERY;
        (0..trains as usize).flat_map(move |train| {
            let head = (seconds * SPEED + train as f32 * EVERY) % cycle;
            (0..TAIL).filter_map(move |ix| {
                let far = head - ix as f32 * STEP;
                let fresh = 1. - ix as f32 / TAIL as f32;
                (0. ..=self.long).contains(&far).then(|| (along(&self.path, far), fresh))
            })
        })
    }
}

#[derive(Default)]
pub struct Moving {
    pub streams: Vec<Stream>,
    pub spins: Vec<Rect>,
    pub covers: Vec<Rect>,
}

impl Moving {
    fn is_empty(&self) -> bool {
        self.streams.is_empty() && self.spins.is_empty()
    }
}

pub struct Sparks {
    now: Rc<Moving>,
    scroll: ScrollHandle,
    zoom: f32,
    since: Instant,
    next: Option<Task<()>>,
    _active: Subscription,
}

impl Sparks {
    pub fn new(scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _active = cx.observe_window_activation(window, |_, _, cx| cx.notify());
        let (now, since) = (Rc::default(), Instant::now());
        Self { now, scroll, zoom: 1., since, next: None, _active }
    }

    pub fn show(&mut self, moving: Moving, zoom: f32, cx: &mut Context<Self>) {
        if moving.is_empty() {
            self.next = None;
            if self.now.is_empty() {
                return;
            }
        }
        (self.now, self.zoom) = (Rc::new(moving), zoom);
        cx.notify();
    }

    fn wait(&mut self, cx: &mut Context<Self>) {
        self.next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK).await;
            this.update(cx, |this, cx| {
                this.next = None;
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for Sparks {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = seen(&self.scroll, self.zoom);
        let near = |rect: &Rect| view.is_none_or(|view| view.meets(rect));
        let now = self.now.clone();
        let mut rects = now.streams.iter().map(|s| &s.room).chain(&now.spins);
        let moving = rects.any(near) && window.is_window_active() && !cx.reduce_motion();
        if !moving {
            self.next = None;
        } else if self.next.is_none() {
            self.wait(cx);
        }
        let z = self.zoom;
        let seconds = self.since.elapsed().as_secs_f32() % 3600.;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let seen = window.content_mask().bounds;
                let grains = now.streams.iter().filter(|_| moving);
                for (spot, fresh) in grains.flat_map(|s| s.grains(seconds)) {
                    if !now.covers.iter().any(|list| list.holds(spot)) {
                        paint(bounds, spot, fresh, z, seen, window);
                    }
                }
                let turn = if moving { seconds / TURN % 1. } else { 0. };
                for spin in &now.spins {
                    draw_spin(bounds, *spin, turn, z, seen, window, cx);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

fn draw_spin(
    bounds: Bounds<Pixels>,
    spin: Rect,
    turn: f32,
    z: f32,
    seen: Bounds<Pixels>,
    window: &mut Window,
    cx: &App,
) {
    let at = bounds.origin + point(px(spin.x * z), px(spin.y * z));
    let spot = Bounds::new(at, size(px(spin.w * z), px(spin.h * z)));
    if seen.intersects(&spot) {
        let (center, scale) = (spot.center(), window.scale_factor());
        let turned = TransformationMatrix::unit()
            .translate(center.scale(scale))
            .rotate(percentage(turn).into())
            .translate(center.scale(-scale));
        let color = COLOR_ACCENT_CERENKOV.into();
        window.paint_svg(spot, "wait".into(), None, turned, color, cx).ok();
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    spot: Spot,
    fresh: f32,
    z: f32,
    seen: Bounds<Pixels>,
    window: &mut Window,
) {
    let side = px((1.5 + 3. * fresh) * z);
    let center = bounds.origin + point(px(spot.0 * z), px(spot.1 * z));
    let grain = Bounds::centered_at(center, size(side, side));
    if seen.intersects(&grain) {
        let color: Rgba = fade(COLOR_SEMANTIC_RUNNING, 0.25 + 0.75 * fresh);
        window.paint_quad(fill(grain, color).corner_radii(side / 2.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grains_move_forward_and_never_leave_the_cable() {
        let stream = Stream::new(vec![(0., 0.), (300., 0.)]);
        for tick in 0..400 {
            let grains: Vec<_> = stream.grains(tick as f32 * 0.04).collect();
            assert!(grains.len() <= 3 * TAIL);
            assert!(grains.iter().all(|((x, y), _)| (0. ..=300.).contains(x) && *y == 0.));
        }
        let head = |seconds: f32| stream.grains(seconds).find(|g| g.1 == 1.).unwrap().0.0;
        assert!(head(1.) < head(1.5));
    }
}
