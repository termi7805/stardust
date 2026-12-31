use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, AppContext as _, Context, DevicePixels, Entity, RenderImage, SvgRenderer, SvgSize, Task,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, Limits, imageops::FilterType};

use super::{Kind, Shot, document::Document};
use crate::files::{Reach, Root, Stamp};

const MAX_BYTES: u64 = 20 * 1024 * 1024;
const HEAD_BYTES: u64 = 256 * 1024;
const MAX_SVG_BYTES: usize = 512 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 40_000_000;
const MAX_DECODED: u64 = 256 * 1024 * 1024;
const MAX_DOTS: u32 = 4096;
const MAX_TALL_DOTS: u32 = 8192;
const MAX_DRAWN: u64 = 24_000_000;
const MAX_MEASURED: usize = 400;
const KEPT: usize = 96 * 1024 * 1024;
const SVG_USES: usize = 16;
const SVG_DEPTH: usize = 64;

pub type Dots = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known {
    pub size: Option<(f32, f32)>,
    stamp: Option<Stamp>,
}

pub type Sizes = HashMap<PathBuf, Known>;

enum Slot {
    Waiting,
    Ready(Arc<RenderImage>),
    Failed,
}

pub enum Look {
    Reading,
    Ready(Arc<RenderImage>),
    Failed,
}

#[derive(Default)]
pub struct Pictures {
    sizes: Sizes,
    slots: HashMap<(PathBuf, Dots), (Slot, u64)>,
    frame: u64,
    loading: Option<Task<()>>,
}

pub fn measured(document: &Document, root: &Root, known: &Sizes) -> Sizes {
    let mut found = Sizes::new();
    let shots = document.blocks.iter().filter_map(|block| match &block.kind {
        Kind::Pictures(shots) => Some(shots),
        _ => None,
    });
    for Shot { path, .. } in shots.flatten() {
        if found.len() == MAX_MEASURED {
            break;
        }
        if !known.contains_key(path) && !found.contains_key(path) {
            found.insert(path.clone(), measure(root, path));
        }
    }
    found
}

impl Pictures {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            for (slot, _) in this.slots.values() {
                forget(slot, cx);
            }
        })
        .detach();
        Self::default()
    }

    pub fn sizes(&self) -> &Sizes {
        &self.sizes
    }

    pub fn learn(&mut self, sizes: Sizes) {
        self.sizes.extend(sizes);
    }

    pub fn look(this: &Entity<Self>, path: &Path, dots: Dots, root: &Root, cx: &mut App) -> Look {
        this.update(cx, |this, cx| {
            let frame = this.frame;
            let key = (path.to_owned(), dots);
            let (slot, seen) = this.slots.entry(key).or_insert_with(|| (Slot::Waiting, frame));
            *seen = frame;
            let look = match slot {
                Slot::Waiting => None,
                Slot::Ready(image) => Some(Look::Ready(image.clone())),
                Slot::Failed => Some(Look::Failed),
            };
            this.load(root, cx);
            look.unwrap_or_else(|| this.other(path).map_or(Look::Reading, Look::Ready))
        })
    }

    fn other(&mut self, path: &Path) -> Option<Arc<RenderImage>> {
        let frame = self.frame;
        let same = self.slots.iter_mut().filter(|((own, _), _)| own == path);
        let ready = same.filter_map(|(_, (slot, seen))| match slot {
            Slot::Ready(image) => Some((image, seen)),
            _ => None,
        });
        let (image, seen) = ready.max_by_key(|(_, seen)| **seen)?;
        *seen = frame;
        Some(image.clone())
    }

    pub fn sweep(&mut self, cx: &mut Context<Self>) {
        self.frame += 1;
        let mut kept: usize = self.slots.values().map(|(slot, _)| size(slot)).sum();
        while kept > KEPT {
            let old = self.slots.iter().filter(|(_, (slot, _))| size(slot) > 0);
            let old = old.min_by_key(|(_, (_, seen))| *seen);
            let Some((key, _)) = old.filter(|(_, (_, seen))| seen + 1 < self.frame) else { break };
            let key = key.clone();
            if let Some((slot, _)) = self.slots.remove(&key) {
                kept -= size(&slot);
                forget(&slot, cx);
            }
        }
        let frame = self.frame;
        let wanted = |slot: &Slot, seen: u64| !matches!(slot, Slot::Waiting) || seen + 1 >= frame;
        self.slots.retain(|_, (slot, seen)| wanted(slot, *seen));
    }

    pub fn check(&mut self, root: &Root, cx: &mut Context<Self>) {
        let known: Vec<_> = self.sizes.iter().map(|(path, known)| (path.clone(), *known)).collect();
        let root = root.clone();
        let changed = cx.background_spawn(async move {
            let changed =
                |(path, known): &(PathBuf, Known)| root.stamp(path, Reach::Project) != known.stamp;
            let changed = known.into_iter().filter(changed);
            changed.map(|(path, _)| (measure(&root, &path), path)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let changed = changed.await;
            let _ = this.update(cx, |this, cx| {
                for (known, path) in &changed {
                    this.sizes.insert(path.clone(), *known);
                    for (_, (slot, _)) in this.slots.extract_if(|(own, _), _| own == path) {
                        forget(&slot, cx);
                    }
                }
                if !changed.is_empty() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn find_out(this: &Entity<Self>, path: &Path, root: &Root, cx: &mut App) {
        this.update(cx, |_, cx| {
            let (path, root) = (path.to_owned(), root.clone());
            let read = cx.background_spawn(async move { (measure(&root, &path), path) });
            cx.spawn(async move |this, cx| {
                let (known, path) = read.await;
                let _ = this.update(cx, |this, cx| {
                    if this.sizes.insert(path, known) != Some(known) {
                        cx.notify();
                    }
                });
            })
            .detach();
        });
    }

    fn load(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        let waiting = self.slots.iter().filter(|(_, (slot, _))| matches!(slot, Slot::Waiting));
        let Some((key, _)) = waiting.max_by_key(|(_, (_, seen))| *seen) else { return };
        let (key, root, svg) = (key.clone(), root.clone(), cx.svg_renderer());
        let (path, dots) = key.clone();
        let read = cx.background_spawn(async move { open(&root, &path, dots, &svg) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let image = read.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                if let Some((slot, _)) = this.slots.get_mut(&key) {
                    *slot = image.map_or(Slot::Failed, |image| Slot::Ready(Arc::new(image)));
                }
                cx.notify();
            });
        }));
    }
}

fn size(slot: &Slot) -> usize {
    match slot {
        Slot::Ready(image) => image.as_bytes(0).map_or(0, <[u8]>::len),
        Slot::Waiting | Slot::Failed => 0,
    }
}

fn forget(slot: &Slot, cx: &mut App) {
    if let Slot::Ready(image) = slot {
        cx.drop_image(image.clone(), None);
    }
}

fn is_svg(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("svg"))
}

fn measure(root: &Root, path: &Path) -> Known {
    let stamp = root.stamp(path, Reach::Project);
    let whole = || root.bytes(path, Reach::Project, MAX_BYTES).ok();
    let size = if is_svg(path) {
        whole().and_then(|bytes| svg_size(svg_text(&bytes)?))
    } else {
        let head = root.head(path, Reach::Project, HEAD_BYTES).ok();
        let size = head.and_then(|head| picture_size(&head));
        let size = size.or_else(|| picture_size(&whole()?));
        size.map(|(width, height)| (width as f32, height as f32))
    };
    Known { size, stamp }
}

pub fn dots(path: &Path, natural: (f32, f32), shown: (f32, f32)) -> Dots {
    let (width, height) = (shown.0.max(1.), shown.1.max(1.));
    let most =
        if is_svg(path) { f32::INFINITY } else { (natural.0 / width).min(natural.1 / height) };
    let area = (MAX_DRAWN as f32 / (width * height)).sqrt();
    let share = (MAX_DOTS as f32 / width).min(MAX_TALL_DOTS as f32 / height).min(most).min(area);
    let side = |side: f32| (side * share.min(1.)).round().max(1.) as u32;
    (side(width), side(height))
}

fn open(root: &Root, path: &Path, dots: Dots, svg: &SvgRenderer) -> Option<RenderImage> {
    let bytes = root.bytes(path, Reach::Project, MAX_BYTES).ok()?;
    if is_svg(path) { drawn(&bytes, dots, svg) } else { decoded(&bytes, dots) }
}

fn picture_size(bytes: &[u8]) -> Option<Dots> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let turned = decoder.orientation().ok()?.to_exif() >= 5;
    (width.min(height) > 0).then_some(if turned { (height, width) } else { (width, height) })
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    limits
}

fn decoded(bytes: &[u8], (width, height): Dots) -> Option<RenderImage> {
    picture_size(bytes)?;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().ok()?;
    let turned = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(turned);
    if (image.width(), image.height()) != (width, height) {
        image = image.resize_exact(width, height, FilterType::CatmullRom);
    }
    let mut pixels = image.into_rgba8();
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(RenderImage::new([Frame::new(pixels)]))
}

fn svg_text(bytes: &[u8]) -> Option<&str> {
    let small = Some(bytes).filter(|bytes| bytes.len() <= MAX_SVG_BYTES)?;
    str::from_utf8(small).ok().filter(|text| is_plain(text))
}

fn svg_size(svg: &str) -> Option<(f32, f32)> {
    let root = super::html::svg_root(svg)?;
    let length = |name| {
        let text = root.get(name)?;
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
        let each = match text[end..].trim() {
            "" | "px" => 1.,
            "pt" => 4. / 3.,
            "in" => 96.,
            "cm" => 96. / 2.54,
            "mm" => 96. / 25.4,
            _ => return None,
        };
        text[..end].parse::<f32>().ok().map(|n| n * each).filter(|n| *n > 0.)
    };
    let shape = root.get("viewbox").and_then(|text| {
        let numbers = text.split([' ', ',', '\n', '\t']).filter(|n| !n.is_empty());
        let numbers: Vec<f32> = numbers.map_while(|n| n.parse().ok()).collect();
        let &[_, _, width, height] = &numbers[..] else { return None };
        (width > 0. && height > 0.).then_some((width, height))
    });
    let size = match (length("width"), length("height"), shape) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(shape)) => (width, width * shape.1 / shape.0),
        (None, Some(height), Some(shape)) => (height * shape.0 / shape.1, height),
        (None, None, Some(shape)) => shape,
        (width, height, None) => (width.unwrap_or(100.), height.unwrap_or(100.)),
    };
    (size.0.is_finite() && size.1.is_finite()).then_some(size)
}

fn drawn(bytes: &[u8], (width, height): Dots, svg: &SvgRenderer) -> Option<RenderImage> {
    let drawing = svg.parse_svg(svg_text(bytes)?.as_bytes()).ok()?;
    let side = |side: u32| DevicePixels(side as i32);
    let dots = SvgSize::ExactSize(gpui::size(side(width), side(height)));
    Arc::into_inner(svg.render_parsed(&drawing, dots).ok()?)
}

fn is_plain(svg: &str) -> bool {
    let (mut depth, mut uses, mut rest) = (0_usize, 0, svg);
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        let skipped = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>")];
        if let Some((_, close)) = skipped.iter().find(|(open, _)| rest.starts_with(open)) {
            let Some(end) = rest.find(close) else { return false };
            rest = &rest[end..];
            continue;
        }
        if rest.starts_with('!') {
            let kind = rest.split('>').next().unwrap_or_default();
            if !kind.starts_with("!DOCTYPE") || kind.contains('[') {
                return false;
            }
            continue;
        }
        let (mut quote, mut last) = (None, ' ');
        let end = rest.char_indices().find(|(_, c)| {
            let closes = quote.is_none() && *c == '>';
            match quote {
                Some(open) if open == *c => quote = None,
                None if matches!(c, '"' | '\'') => quote = Some(*c),
                _ => {}
            }
            if !closes {
                last = *c;
            }
            closes
        });
        let Some((end, _)) = end else { return false };
        let tag = &rest[..end];
        rest = &rest[end..];
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
            continue;
        }
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        let name = name.rsplit(':').next().unwrap_or_default();
        uses += usize::from(name == "use");
        depth += usize::from(last != '/');
        if matches!(name, "image" | "feImage") || uses > SVG_USES || depth > SVG_DEPTH {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_that_reads_other_files_or_grows_is_refused() {
        assert!(is_plain(r#"<?xml version="1.0"?><!-- <image> --><svg><g a=">"/><use/></svg>"#));
        for bad in [
            r#"<svg><image href="/etc/x.png"/></svg>"#,
            r#"<svg><x:image xlink:href="../x.png"/></svg>"#,
            "<svg><filter><feImage href='a.png'/></filter></svg>",
            r#"<!DOCTYPE svg [<!ENTITY a "b">]><svg/>"#,
            "<svg",
            "<!-- ",
        ] {
            assert!(!is_plain(bad), "{bad}");
        }
        assert!(!is_plain(&"<g a='/>'>".repeat(SVG_DEPTH + 1)));
        assert!(!is_plain(&"<use/>".repeat(SVG_USES + 1)));
    }

    #[test]
    fn a_picture_is_read_within_its_limits() {
        let png = |width, height| {
            let mut bytes = Cursor::new(vec![]);
            DynamicImage::new_luma8(width, height)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        assert_eq!(picture_size(&png(3200, 100)), Some((3200, 100)));
        let image = decoded(&png(3200, 100), (1600, 50)).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (1600, 50));
        assert!(decoded(&png(MAX_SIDE + 1, 1), (9, 9)).is_none());
        assert!(decoded(&png(8000, 8000), (9, 9)).is_none());
        assert!(decoded(b"\x89PNG\r\n\x1a\nroto", (9, 9)).is_none());
        assert!(decoded(b"", (9, 9)).is_none());
    }

    #[test]
    fn a_picture_is_drawn_with_the_dots_it_takes() {
        let (png, svg) = (Path::new("a.png"), Path::new("a.SVG"));
        assert_eq!(dots(png, (800., 400.), (400., 200.)), (400, 200));
        assert_eq!(dots(png, (800., 400.), (1600., 800.)), (800, 400));
        assert_eq!(dots(svg, (800., 400.), (1600., 800.)), (1600, 800));
        assert_eq!(dots(svg, (1., 1.), (0., 0.)), (1, 1));
        for shown in [(90_000., 10.), (10., 90_000.), (90_000., 90_000.)] {
            let (width, height) = dots(svg, (1., 1.), shown);
            assert!(width <= MAX_DOTS && height <= MAX_TALL_DOTS);
            assert!(u64::from(width) * u64::from(height) <= MAX_DRAWN + u64::from(MAX_TALL_DOTS));
        }
    }

    #[test]
    fn a_drawing_tells_its_size() {
        let size = |attributes: &str| svg_size(&format!("<?xml?><!-- > --><svg {attributes}>"));
        assert_eq!(size("width='30' height=\"20px\" viewBox='0 0 9 9'"), Some((30., 20.)));
        assert_eq!(size("viewBox='0 0 1200 400'"), Some((1200., 400.)));
        assert_eq!(size("width='100%' viewBox='0,0,12,4'"), Some((12., 4.)));
        assert_eq!(size("height='8' viewBox='0 0 12 4'"), Some((24., 8.)));
        assert_eq!(size("width='0' viewBox='0 0 0 4'"), Some((100., 100.)));
        assert_eq!(svg_size("<g><svg width='3' height='3'/></g>"), None);
        assert_eq!(svg_size(""), None);
    }
}
