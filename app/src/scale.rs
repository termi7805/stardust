use std::cell::Cell;

use gpui::{
    App, Context, Global, ListState, Pixels, ScrollHandle, UniformListScrollHandle, Window,
};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;

const USUAL: u16 = 100;
const STEP: u16 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Interface,
    Code,
}

impl Part {
    pub const ALL: [Self; 2] = [Self::Interface, Self::Code];

    fn ends(self) -> (u16, u16) {
        match self {
            Self::Interface => (80, 140),
            Self::Code => (80, 200),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Larger,
    Smaller,
    Usual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sizes {
    interface: u16,
    code: u16,
}

impl Default for Sizes {
    fn default() -> Self {
        Self { interface: USUAL, code: USUAL }
    }
}

impl Global for Sizes {}

impl Sizes {
    pub fn of(self, part: Part) -> u16 {
        let (least, most) = part.ends();
        let size = match part {
            Part::Interface => self.interface,
            Part::Code => self.code,
        };
        size.clamp(least, most)
    }

    fn put(&mut self, part: Part, size: u16) {
        match part {
            Part::Interface => self.interface = size,
            Part::Code => self.code = size,
        }
    }

    pub fn can(self, part: Part, step: Step) -> bool {
        self.after(&[part], step).of(part) != self.of(part)
    }

    pub fn after(self, parts: &[Part], step: Step) -> Self {
        let mut sizes = self;
        for part in Part::ALL {
            let ((least, most), size) = (part.ends(), self.of(part));
            let size = match step {
                _ if !parts.contains(&part) => size,
                Step::Larger => (size + STEP).min(most),
                Step::Smaller => (size - STEP).max(least),
                Step::Usual => USUAL,
            };
            sizes.put(part, size);
        }
        sizes
    }

    fn apply(self) {
        INTERFACE.set(f32::from(self.of(Part::Interface)) / 100.);
        CODE.set(f32::from(self.of(Part::Code)) / 100.);
    }
}

thread_local! {
    static INTERFACE: Cell<f32> = const { Cell::new(1.) };
    static CODE: Cell<f32> = const { Cell::new(1.) };
}

pub fn px(length: f32) -> Pixels {
    gpui::px(length * INTERFACE.get())
}

pub fn units(length: Pixels) -> f32 {
    f32::from(length) / INTERFACE.get()
}

pub fn code_px(length: f32) -> Pixels {
    gpui::px(length * CODE.get())
}

pub fn init(sizes: Sizes, cx: &mut App) {
    sizes.apply();
    cx.set_global(sizes);
    cx.refresh_windows();
}

pub fn sizes(cx: &App) -> Sizes {
    cx.try_global::<Sizes>().copied().unwrap_or_default()
}

pub fn change(parts: &[Part], step: Step, cx: &mut App) -> std::io::Result<()> {
    let old = sizes(cx);
    let new = old.after(parts, step);
    if new == old {
        return Ok(());
    }
    init(new, cx);
    Settings { sizes: new, ..Settings::load() }.save()
}

pub trait Place: Clone + 'static {
    fn grow(&self, by: f32);
}

impl Place for ScrollHandle {
    fn grow(&self, by: f32) {
        self.set_offset(self.offset() * by);
    }
}

impl Place for UniformListScrollHandle {
    fn grow(&self, by: f32) {
        self.0.borrow().base_handle.grow(by);
    }
}

impl Place for ListState {
    fn grow(&self, _: f32) {
        self.remeasure();
    }
}

pub fn keep<P: Place, T: 'static>(place: P, part: Part, cx: &mut Context<T>) -> P {
    let (kept, mut old) = (place.clone(), sizes(cx));
    cx.observe_global::<Sizes>(move |_, cx| {
        let new = sizes(cx);
        kept.grow(f32::from(new.of(part)) / f32::from(old.of(part)));
        old = new;
    })
    .detach();
    place
}

pub fn scroll(page: &'static str, window: &mut Window, cx: &mut App) -> ScrollHandle {
    let now = sizes(cx);
    let state = window.use_keyed_state(page, cx, |_, _| (ScrollHandle::new(), now));
    state.update(cx, |(handle, old), _| {
        if now != *old {
            handle.grow(f32::from(now.of(Part::Interface)) / f32::from(old.of(Part::Interface)));
            *old = now;
        }
        handle.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_size_changes_on_its_own_and_stops_at_its_ends() {
        let usual = Sizes::default();
        let code = usual.after(&[Part::Code], Step::Larger);
        assert_eq!((code.of(Part::Interface), code.of(Part::Code)), (100, 110));
        let far = |step| (0..30).fold(usual, |sizes, _| sizes.after(&Part::ALL, step));
        for part in Part::ALL {
            let (least, most) = part.ends();
            assert_eq!((far(Step::Smaller).of(part), far(Step::Larger).of(part)), (least, most));
            assert!(!far(Step::Larger).can(part, Step::Larger));
            assert!(!usual.can(part, Step::Usual) && code.can(part, Step::Smaller));
        }
        assert_eq!(far(Step::Larger).after(&Part::ALL, Step::Usual), usual);
    }

    #[test]
    fn a_saved_size_out_of_range_is_brought_back() {
        let sizes: Sizes = serde_json::from_str(r#"{"interface": 900}"#).unwrap();
        assert_eq!((sizes.of(Part::Interface), sizes.of(Part::Code)), (140, 100));
        assert_eq!(sizes.after(&[Part::Interface], Step::Smaller).of(Part::Interface), 130);
    }

    #[test]
    fn lengths_follow_their_own_size() {
        Sizes { interface: 120, code: 200 }.apply();
        assert_eq!((px(10.), code_px(10.)), (gpui::px(12.), gpui::px(20.)));
        assert!((units(px(37.)) - 37.).abs() < 1e-4);
    }
}
