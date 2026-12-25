use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, AppContext as _, Context, Entity, RenderImage, SMOOTH_SVG_SCALE_FACTOR, SvgRenderer, Task,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, Limits};

use crate::files::{Reach, Root, Stamp};

const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SVG_BYTES: usize = 512 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 40_000_000;
const MAX_DECODED: u64 = 256 * 1024 * 1024;
const KEPT_WIDTH: u32 = 1600;
const KEPT_HEIGHT: u32 = 4096;
const KEPT: usize = 64 * 1024 * 1024;
const SVG_USES: usize = 16;
const SVG_DEPTH: usize = 64;

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    stamp: Option<Stamp>,
}

enum Slot {
    Waiting,
    Ready(Picture),
    Failed(Option<Stamp>),
}

pub enum Look {
    Reading,
    Ready(Picture),
    Failed,
}

#[derive(Default)]
pub struct Pictures {
    slots: HashMap<PathBuf, (Slot, u64)>,
    frame: u64,
    loading: Option<Task<()>>,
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

    pub fn look(this: &Entity<Self>, path: &Path, root: &Root, cx: &mut App) -> Look {
        this.update(cx, |this, cx| {
            let frame = this.frame;
            let waiting = || (Slot::Waiting, frame);
            let (slot, seen) = this.slots.entry(path.to_owned()).or_insert_with(waiting);
            *seen = frame;
            let look = match slot {
                Slot::Waiting => Look::Reading,
                Slot::Ready(picture) => Look::Ready(picture.clone()),
                Slot::Failed(_) => Look::Failed,
            };
            this.load(root, cx);
            look
        })
    }

    pub fn sweep(&mut self, cx: &mut Context<Self>) {
        self.frame += 1;
        let mut kept: usize = self.slots.values().map(|(slot, _)| size(slot)).sum();
        while kept > KEPT {
            let old = self.slots.iter().filter(|(_, (slot, _))| size(slot) > 0);
            let old = old.min_by_key(|(_, (_, seen))| *seen);
            let Some((path, _)) = old.filter(|(_, (_, seen))| seen + 1 < self.frame) else { break };
            let path = path.clone();
            if let Some((slot, _)) = self.slots.remove(&path) {
                kept -= size(&slot);
                forget(&slot, cx);
            }
        }
        let frame = self.frame;
        let wanted = |slot: &Slot, seen: u64| !matches!(slot, Slot::Waiting) || seen + 1 >= frame;
        self.slots.retain(|_, (slot, seen)| wanted(slot, *seen));
    }

    pub fn check(&mut self, root: &Root, cx: &mut Context<Self>) {
        let known: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(path, (slot, _))| match slot {
                Slot::Waiting => None,
                Slot::Ready(Picture { stamp, .. }) | Slot::Failed(stamp) => {
                    Some((path.clone(), *stamp))
                }
            })
            .collect();
        let root = root.clone();
        let changed = cx.background_spawn(async move {
            let changed = |(path, stamp): &(PathBuf, _)| root.stamp(path, Reach::Project) != *stamp;
            known.into_iter().filter(changed).map(|(path, _)| path).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let changed = changed.await;
            let _ = this.update(cx, |this, cx| {
                for path in &changed {
                    if let Some((slot, _)) = this.slots.remove(path) {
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

    fn load(&mut self, root: &Root, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        let waiting = self.slots.iter().find(|(_, (slot, _))| matches!(slot, Slot::Waiting));
        let Some((path, _)) = waiting else { return };
        let (path, root, svg) = (path.clone(), root.clone(), cx.svg_renderer());
        let from = path.clone();
        let read = cx.background_spawn(async move { open(&root, &from, &svg) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let slot = read.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                if let Some((held, _)) = this.slots.get_mut(&path) {
                    *held = slot;
                }
                cx.notify();
            });
        }));
    }
}

fn size(slot: &Slot) -> usize {
    match slot {
        Slot::Ready(picture) => picture.image.as_bytes(0).map_or(0, <[u8]>::len),
        Slot::Waiting | Slot::Failed(_) => 0,
    }
}

fn forget(slot: &Slot, cx: &mut App) {
    if let Slot::Ready(picture) = slot {
        cx.drop_image(picture.image.clone(), None);
    }
}

fn open(root: &Root, path: &Path, svg: &SvgRenderer) -> Slot {
    let stamp = root.stamp(path, Reach::Project);
    let Ok(bytes) = root.bytes(path, Reach::Project, MAX_BYTES) else {
        return Slot::Failed(stamp);
    };
    let ending = path.extension().unwrap_or_default();
    let image =
        if ending.eq_ignore_ascii_case("svg") { drawn(&bytes, svg) } else { decoded(&bytes) };
    match image {
        Some((image, width, height)) => {
            Slot::Ready(Picture { image: Arc::new(image), width, height, stamp })
        }
        None => Slot::Failed(stamp),
    }
}

fn decoded(bytes: &[u8]) -> Option<(RenderImage, f32, f32)> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok();
    let (width, height) = reader()?.into_dimensions().ok()?;
    if width.max(height) > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    let mut reader = reader()?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let turned = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(turned);
    let (width, height) = (image.width(), image.height());
    if width > KEPT_WIDTH || height > KEPT_HEIGHT {
        image = image.thumbnail(KEPT_WIDTH, KEPT_HEIGHT);
    }
    let mut pixels = image.into_rgba8();
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some((RenderImage::new([Frame::new(pixels)]), width as f32, height as f32))
}

fn drawn(bytes: &[u8], svg: &SvgRenderer) -> Option<(RenderImage, f32, f32)> {
    let small = Some(bytes).filter(|bytes| bytes.len() <= MAX_SVG_BYTES)?;
    let text = str::from_utf8(small).ok().filter(|text| is_plain(text))?;
    let image = svg.render_single_frame(text.as_bytes(), 1.).ok()?;
    let image = Arc::into_inner(image)?;
    let size = image.size(0);
    let shown = |side: i32| side as f32 / SMOOTH_SVG_SCALE_FACTOR;
    Some((image, shown(size.width.0), shown(size.height.0)))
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
        let (image, width, height) = decoded(&png(3200, 100)).unwrap();
        assert_eq!((width, height), (3200., 100.));
        assert_eq!(image.size(0).width.0, KEPT_WIDTH as i32);
        assert!(decoded(&png(MAX_SIDE + 1, 1)).is_none());
        assert!(decoded(&png(8000, 8000)).is_none());
        assert!(decoded(b"\x89PNG\r\n\x1a\nroto").is_none());
        assert!(decoded(b"").is_none());
    }
}
