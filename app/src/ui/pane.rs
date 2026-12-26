use gpui::{Div, Pixels, div, prelude::*, px};

use super::widgets::*;
use crate::theme::*;

const WIDEST: f32 = 520.;
const LEAST: f32 = 340.;
const REST: f32 = 420.;
pub const GAP: f32 = 12.;

pub struct Resizing;

pub fn roomy(center: f32) -> bool {
    center >= LEAST + REST + GAP
}

pub fn fitted(width: f32, center: f32) -> f32 {
    width.min(center - REST - GAP).max(LEAST)
}

pub fn wide(chosen: Option<f32>, center: f32) -> f32 {
    let usual = (center * 0.46).min(WIDEST);
    chosen.filter(|_| roomy(center)).map_or(usual, |width| fitted(width, center))
}

pub fn edge(width: f32) -> Pixels {
    px(if width > WIDEST { 20. } else { 16. })
}

pub fn side(width: f32) -> Div {
    card().relative().w(px(width)).flex_none().mr(px(GAP)).mb_3().flex().flex_col()
}

pub fn grip() -> Div {
    div().w(px(2.)).h_full().group_hover("resize", |s| s.bg(fade(COLOR_ACCENT_CERENKOV, 0.6)))
}
