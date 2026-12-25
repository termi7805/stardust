use gpui::{Div, Rgba, Stateful, div, prelude::*, px};

use super::widgets::*;
use crate::theme::*;

const WIDTH: f32 = 324.;
const HEIGHT: f32 = 44.;
const GRAINS: usize = 46;
const PALE: Rgba = Rgba { r: 0.81, g: 0.91, b: 1., a: 1. };

struct Grain {
    x: f32,
    y: f32,
    size: f32,
}

fn grain(ix: usize) -> Grain {
    let scatter = |seed: usize| ((ix * seed + 17) % 101) as f32 / 101.;
    let along = (ix as f32 + 0.5) / GRAINS as f32;
    Grain {
        x: along * WIDTH,
        y: HEIGHT / 2. + (scatter(37) - 0.5) * (4. + 26. * along),
        size: 1.5 + 2.5 * along * scatter(59),
    }
}

fn center(ix: usize, count: usize) -> f32 {
    (ix as f32 + 0.5) * WIDTH / count as f32
}

fn blend(from: Rgba, to: Rgba, share: f32) -> Rgba {
    let mix = |a: f32, b: f32| a + (b - a) * share;
    Rgba { r: mix(from.r, to.r), g: mix(from.g, to.g), b: mix(from.b, to.b), a: mix(from.a, to.a) }
}

fn round(x: f32, y: f32, size: f32, color: Rgba) -> Div {
    div()
        .absolute()
        .left(px(x - size / 2.))
        .top(px(y - size / 2.))
        .size(px(size))
        .rounded_full()
        .bg(color)
}

pub fn trail(
    count: usize,
    chosen: Option<usize>,
    stops: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let reach = chosen.map_or(0., |ix| center(ix, count));
    let middle = HEIGHT / 2.;
    let dust = (0..GRAINS).map(|ix| {
        let Grain { x, y, size } = grain(ix);
        let lit = blend(PALE, COLOR_ACCENT_CERENKOV, x / WIDTH);
        round(x, y, size, if x <= reach { lit } else { veil(0.16) })
    });
    let marks = (0..count).filter(|ix| Some(*ix) != chosen).map(|ix| {
        let x = center(ix, count);
        let lit = blend(PALE, COLOR_ACCENT_CERENKOV, x / WIDTH);
        round(x, middle, 7., if x <= reach { lit } else { COLOR_TEXT_MUTED })
    });
    let star = chosen.map(|_| {
        let glow =
            |size: f32, a: f32| round(reach, middle, size, Rgba { a, ..COLOR_ACCENT_CERENKOV });
        let size = 26.;
        let star = div()
            .absolute()
            .left(px(reach - size / 2.))
            .top(px(middle - size / 2.))
            .child(glyph("star", size, COLOR_TEXT_PRIMARY));
        [glow(38., 0.12), glow(26., 0.22), star]
    });
    div()
        .relative()
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .children(dust)
        .children(marks)
        .children(star.into_iter().flatten())
        .child(div().absolute().size_full().flex().children(stops))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dust_and_stops_stay_inside() {
        for ix in 0..GRAINS {
            let Grain { x, y, size } = grain(ix);
            assert!(x >= size && x + size <= WIDTH && y >= size && y + size <= HEIGHT, "{ix}");
        }
        assert_eq!((center(0, 4), center(3, 4)), (40.5, 283.5));
    }
}
