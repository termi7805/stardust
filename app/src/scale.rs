use std::cell::Cell;

use gpui::{
    App, Context, Global, ListState, Pixels, ScrollHandle, UniformListScrollHandle, Window,
};
use serde::{Deserialize, Serialize};

use crate::{settings::Settings, theme::TYPOGRAPHY_BASE_SIZE_PX};

const USUAL: f32 = 100.;
const MAIN_PX: f32 = TYPOGRAPHY_BASE_SIZE_PX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Percent,
    Pixels,
}

impl Unit {
    pub fn sign(self) -> &'static str {
        match self {
            Self::Percent => "%",
            Self::Pixels => "px",
        }
    }

    fn step(self) -> f32 {
        match self {
            Self::Percent => 10.,
            Self::Pixels => 1.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Interface,
    Code,
}

impl Part {
    pub const ALL: [Self; 2] = [Self::Interface, Self::Code];

    fn ends(self) -> (f32, f32) {
        match self {
            Self::Interface => (80., 140.),
            Self::Code => (80., 200.),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Larger,
    Smaller,
    Usual,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sizes {
    interface: f32,
    code: f32,
    pub unit: Unit,
}

impl Default for Sizes {
    fn default() -> Self {
        Self { interface: USUAL, code: USUAL, unit: Unit::default() }
    }
}

impl Global for Sizes {}

impl Sizes {
    fn percent(self, part: Part) -> f32 {
        let (least, most) = part.ends();
        let size = match part {
            Part::Interface => self.interface,
            Part::Code => self.code,
        };
        size.clamp(least, most)
    }

    pub fn of(self, part: Part) -> f32 {
        let size = self.percent(part);
        rounded(match self.unit {
            Unit::Percent => size,
            Unit::Pixels => size * MAIN_PX / 100.,
        })
    }

    pub fn ends(self, part: Part) -> (f32, f32) {
        let (least, most) = part.ends();
        match self.unit {
            Unit::Percent => (least, most),
            Unit::Pixels => ((least * MAIN_PX / 100.).ceil(), (most * MAIN_PX / 100.).floor()),
        }
    }

    fn with(mut self, part: Part, size: f32) -> Self {
        let size = match self.unit {
            Unit::Percent => size,
            Unit::Pixels => size * 100. / MAIN_PX,
        };
        match part {
            Part::Interface => self.interface = size,
            Part::Code => self.code = size,
        }
        self
    }

    pub fn written(self, part: Part, text: &str) -> Option<Self> {
        let text = text.trim();
        let number = text.strip_suffix(self.unit.sign()).unwrap_or(text).trim_end();
        let size = rounded(number.replace(',', ".").parse().ok()?);
        let (least, most) = self.ends(part);
        if size == self.of(part) {
            return Some(self);
        }
        (least..=most).contains(&size).then(|| self.with(part, size))
    }

    pub fn can(self, part: Part, step: Step) -> bool {
        self.after(&[part], step) != self
    }

    pub fn after(self, parts: &[Part], step: Step) -> Self {
        parts.iter().fold(self, |sizes, part| {
            let ((least, most), steps) = (self.ends(*part), self.of(*part) / self.unit.step());
            let size = match step {
                Step::Larger => (steps.floor() + 1.) * self.unit.step(),
                Step::Smaller => (steps.ceil() - 1.) * self.unit.step(),
                Step::Usual => {
                    let usual = sizes.in_unit(Unit::Percent).with(*part, USUAL);
                    return usual.in_unit(self.unit);
                }
            };
            if (least..=most).contains(&size) { sizes.with(*part, size) } else { sizes }
        })
    }

    pub fn in_unit(self, unit: Unit) -> Self {
        Self { unit, ..self }
    }

    fn apply(self) {
        INTERFACE.set(self.percent(Part::Interface) / 100.);
        CODE.set(self.percent(Part::Code) / 100.);
    }
}

fn rounded(size: f32) -> f32 {
    (size * 10.).round() / 10.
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
    set(sizes(cx).after(parts, step), cx)
}

pub fn set(new: Sizes, cx: &mut App) -> std::io::Result<()> {
    if new == sizes(cx) {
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
        kept.grow(new.percent(part) / old.percent(part));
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
            handle.grow(now.percent(Part::Interface) / old.percent(Part::Interface));
            *old = now;
        }
        handle.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXELS: Sizes = Sizes { interface: USUAL, code: USUAL, unit: Unit::Pixels };

    #[test]
    fn each_size_changes_on_its_own_and_stops_at_its_ends() {
        for usual in [Sizes::default(), PIXELS] {
            let code = usual.after(&[Part::Code], Step::Larger);
            assert_eq!(code.of(Part::Interface), usual.of(Part::Interface));
            assert_eq!(code.of(Part::Code), usual.of(Part::Code) + usual.unit.step());
            let far = |step| (0..30).fold(usual, |sizes, _| sizes.after(&Part::ALL, step));
            for part in Part::ALL {
                let ends = (far(Step::Smaller).of(part), far(Step::Larger).of(part));
                assert_eq!(ends, usual.ends(part));
                assert!(!far(Step::Larger).can(part, Step::Larger));
                assert!(!usual.can(part, Step::Usual) && code.can(part, Step::Smaller));
            }
            assert_eq!(far(Step::Larger).after(&Part::ALL, Step::Usual), usual);
        }
    }

    #[test]
    fn what_was_saved_before_reads_the_same() {
        let sizes: Sizes = serde_json::from_str(r#"{"interface": 110, "code": 200}"#).unwrap();
        assert_eq!((sizes.of(Part::Interface), sizes.of(Part::Code)), (110., 200.));
        assert_eq!(sizes.unit, Unit::Percent);
        let sizes: Sizes = serde_json::from_str(r#"{"interface": 900}"#).unwrap();
        assert_eq!((sizes.of(Part::Interface), sizes.of(Part::Code)), (140., 100.));
        assert_eq!(sizes.after(&[Part::Interface], Step::Smaller).of(Part::Interface), 130.);
    }

    #[test]
    fn lengths_follow_their_own_size() {
        Sizes { interface: 120., code: 200., ..Sizes::default() }.apply();
        assert_eq!((px(10.), code_px(10.)), (gpui::px(12.), gpui::px(20.)));
        assert!((units(px(37.)) - 37.).abs() < 1e-4);
    }

    #[test]
    fn pixels_are_those_of_the_main_text_also_after_saving() {
        for size in 11..=26 {
            let sizes = PIXELS.written(Part::Code, &size.to_string()).unwrap();
            let saved = serde_json::to_string(&sizes).unwrap();
            let sizes: Sizes = serde_json::from_str(&saved).unwrap();
            assert_eq!(sizes.of(Part::Code), size as f32);
            sizes.apply();
            assert!((f32::from(code_px(MAIN_PX)) - size as f32).abs() < 1e-4);
        }
    }

    #[test]
    fn the_unit_alone_changes_no_size() {
        let percent = Sizes::default().after(&Part::ALL, Step::Larger);
        let pixels = percent.in_unit(Unit::Pixels);
        assert_eq!((pixels.of(Part::Code), pixels.percent(Part::Code)), (14.3, 110.));
        assert_eq!(pixels.in_unit(Unit::Percent), percent);
        let next = |step| pixels.after(&Part::ALL, step).of(Part::Code);
        assert_eq!((next(Step::Smaller), next(Step::Larger)), (14., 15.));
    }

    #[test]
    fn a_written_size_must_be_a_number_within_its_ends() {
        let read =
            |sizes: Sizes, text| Some(sizes.written(Part::Interface, text)?.of(Part::Interface));
        assert_eq!(read(PIXELS, " 14 px "), Some(14.));
        assert_eq!((read(PIXELS, "14,5"), read(PIXELS, "14.5")), (Some(14.5), Some(14.5)));
        assert_eq!(read(Sizes::default(), "95%"), Some(95.));
        for text in ["", "a", "10", "19", "-14", "inf", "NaN", "14 %"] {
            assert_eq!(read(PIXELS, text), None, "{text}");
        }
        let least = Sizes { interface: 80., ..PIXELS };
        assert_eq!(least.written(Part::Interface, "10.4"), Some(least));
    }
}
