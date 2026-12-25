use std::time::Duration;

use gpui::{App, Bounds, Context, Pixels, Size, Task, Window, WindowBounds, px, size};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;

const SETTLE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    width: u32,
    height: u32,
    maximized: bool,
}

impl Default for Frame {
    fn default() -> Self {
        Self { width: 1480, height: 900, maximized: true }
    }
}

impl Frame {
    pub fn min_size() -> Size<Pixels> {
        size(px(1040.), px(620.))
    }

    fn size(self, screen: Option<Size<Pixels>>) -> Size<Pixels> {
        let wanted = size(px(self.width as f32), px(self.height as f32));
        screen.map_or(wanted, |s| wanted.min(&s)).max(&Self::min_size())
    }

    pub fn bounds(self, cx: &App) -> WindowBounds {
        let screen = cx.primary_display().map(|d| d.bounds().size);
        let bounds = Bounds::centered(None, self.size(screen), cx);
        if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }

    pub fn settle(self, window: &Window) {
        if self.maximized {
            window.on_next_frame(|window, _| {
                if !window.is_maximized() {
                    window.zoom_window();
                }
            });
        }
    }

    fn after(self, now: WindowBounds) -> Self {
        match now {
            WindowBounds::Windowed(b) => Self {
                width: f32::from(b.size.width).round() as u32,
                height: f32::from(b.size.height).round() as u32,
                maximized: false,
            },
            WindowBounds::Maximized(_) => Self { maximized: true, ..self },
            WindowBounds::Fullscreen(_) => self,
        }
    }
}

fn save(window: &Window) {
    if window.is_fullscreen() || !window.is_visible() {
        return;
    }
    let settings = Settings::load();
    let frame = settings.window.after(window.window_bounds());
    if frame != settings.window
        && let Err(e) = (Settings { window: frame, ..settings }).save()
    {
        eprintln!("{e}");
    }
}

fn grown(size: Size<Pixels>, inset: Pixels) -> Size<Pixels> {
    size + gpui::size(inset * 2., inset * 2.)
}

pub fn close(window: &mut Window) {
    save(window);
    window.remove_window();
}

pub fn remember<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    stays: impl Fn(&mut T, &mut Window, &mut Context<T>) -> bool + 'static,
) {
    let mut pending: Option<Task<()>> = None;
    let mut opened = Some(window.window_bounds().get_bounds().size);
    cx.observe_window_bounds(window, move |_, window, cx| {
        if let WindowBounds::Windowed(b) = window.window_bounds()
            && opened != Some(b.size)
            && let Some(size) = opened.take()
            && b.size == grown(size, window.client_inset().unwrap_or_default())
        {
            window.resize(size);
        }
        let task = cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(SETTLE).await;
            cx.update(|window, _| save(window)).ok();
        });
        drop(pending.replace(task));
    })
    .detach();
    let view = cx.weak_entity();
    window.on_window_should_close(cx, move |window, cx| {
        save(window);
        !view.update(cx, |view, cx| stays(view, window, cx)).unwrap_or(false)
    });
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    fn at(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(width), px(height)))
    }

    #[test]
    fn maximizing_keeps_the_size_to_go_back_to() {
        let frame = Frame::default().after(WindowBounds::Windowed(at(1200., 700.)));
        assert_eq!(frame, Frame { width: 1200, height: 700, maximized: false });
        let frame = frame.after(WindowBounds::Maximized(at(1920., 1080.)));
        assert_eq!(frame, Frame { width: 1200, height: 700, maximized: true });
        assert_eq!(frame.after(WindowBounds::Fullscreen(at(1920., 1080.))), frame);
    }

    #[test]
    fn the_size_fits_the_screen_and_the_minimum() {
        let frame = Frame { width: 3000, height: 10, maximized: false };
        let screen = size(px(1920.), px(1080.));
        assert_eq!(frame.size(Some(screen)), size(px(1920.), px(620.)));
        assert_eq!(frame.size(None), size(px(3000.), px(620.)));
    }
}
