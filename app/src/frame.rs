use std::{sync::Arc, time::Duration};

use gpui::{
    App, Bounds, Context, Pixels, PlatformDisplay, Point, SharedString, Size, Task,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, point, px, size,
};
use serde::{Deserialize, Serialize};

use crate::{assets, settings::Settings};

const SETTLE: Duration = Duration::from_millis(400);
#[cfg(target_os = "linux")]
const MANAGED: (Duration, usize) = (Duration::from_millis(25), 40);
const STEP: f32 = 36.;

type Screen = (Option<(u64, u64)>, Bounds<Pixels>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Main,
    Files,
}

impl Which {
    fn min_size(self) -> Size<Pixels> {
        match self {
            Self::Main => size(px(1040.), px(620.)),
            Self::Files => size(px(760.), px(420.)),
        }
    }

    fn frame(self, settings: &Settings) -> Frame {
        match self {
            Self::Main => settings.window,
            Self::Files => settings.files_window.unwrap_or(Frame::FILES),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    width: u32,
    height: u32,
    maximized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<(i32, i32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen: Option<(u64, u64)>,
}

impl Default for Frame {
    fn default() -> Self {
        Self { width: 1480, height: 900, maximized: true, at: None, screen: None }
    }
}

impl Frame {
    pub const FILES: Self =
        Self { width: 1100, height: 760, maximized: false, at: None, screen: None };

    fn size(self, which: Which, screen: Option<Size<Pixels>>) -> Size<Pixels> {
        let wanted = size(px(self.width as f32), px(self.height as f32));
        screen.map_or(wanted, |s| wanted.min(&s)).max(&which.min_size())
    }

    fn place(
        self,
        size: Size<Pixels>,
        step: f32,
        screens: &[Screen],
    ) -> Option<(usize, Bounds<Pixels>)> {
        let (x, y) = self.at?;
        let at = point(px(x as f32 + step), px(y as f32 + step));
        let center = Bounds::new(at, size).center();
        let mut there = screens.iter().enumerate().filter(|(_, (_, area))| area.contains(&center));
        let mine = there.clone().find(|(_, (id, _))| id.is_some() && *id == self.screen);
        let (ix, (_, area)) = mine.or_else(|| there.next())?;
        let last = area.bottom_right() - point(size.width, size.height);
        Some((ix, Bounds::new(at.min(&last).max(&area.origin), size)))
    }

    pub fn options(
        self,
        which: Which,
        title: SharedString,
        open: usize,
        cx: &App,
    ) -> WindowOptions {
        let displays = cx.displays();
        let screens: Vec<_> = displays.iter().map(|d| (uuid(&**d), d.visible_bounds())).collect();
        let screen = cx.primary_display().map(|d| d.bounds().size);
        let size = self.size(which, screen);
        let (ix, bounds) = match self.place(size, open as f32 * STEP, &screens) {
            Some((ix, bounds)) => (Some(ix), bounds),
            None => (None, Bounds::centered(None, size, cx)),
        };
        WindowOptions {
            window_bounds: Some(match self.maximized {
                true => WindowBounds::Maximized(bounds),
                false => WindowBounds::Windowed(bounds),
            }),
            display_id: ix.map(|ix| displays[ix].id()),
            window_min_size: Some(which.min_size()),
            titlebar: Some(TitlebarOptions {
                title: Some(title),
                appears_transparent: true,
                traffic_light_position: Some(point(px(16.), px(17.))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("dev.stardust.app".into()),
            icon: assets::app_icon().map(Arc::new),
            ..Default::default()
        }
    }

    pub fn settle(self, window: &Window) {
        let wanted = self.at.map(|_| window.window_bounds().get_bounds().origin);
        window.on_next_frame(move |window, cx| {
            let put = wanted.filter(|_| !window.is_maximized()).map(|at| put(window, at, cx));
            let task = window.spawn(cx, async move |cx| {
                if let Some(put) = put {
                    put.await;
                }
                let zoom = |window: &mut Window, _: &mut App| {
                    if self.maximized && !window.is_maximized() {
                        window.zoom_window();
                    }
                };
                cx.update(zoom).ok();
            });
            task.detach();
        });
    }

    fn after(self, which: Which, now: WindowBounds) -> Self {
        match now {
            WindowBounds::Windowed(b) => Self {
                width: f32::from(b.size.width).round() as u32,
                height: f32::from(b.size.height).round() as u32,
                maximized: false,
                at: (which == Which::Files)
                    .then(|| (f32::from(b.origin.x) as i32, f32::from(b.origin.y) as i32)),
                screen: self.screen,
            },
            WindowBounds::Maximized(_) => Self { maximized: true, ..self },
            WindowBounds::Fullscreen(_) => self,
        }
    }
}

#[cfg(target_os = "linux")]
fn put(window: &Window, at: Point<Pixels>, cx: &App) -> Task<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt};

    let handle = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw());
    let Ok(RawWindowHandle::Xcb(handle)) = handle else { return Task::ready(()) };
    let id = handle.window.get();
    let [x, y] = [at.x, at.y].map(|v| (f32::from(v) * window.scale_factor()).round() as i32);
    let executor = cx.background_executor().clone();
    cx.background_executor().spawn(async move {
        let Ok((x11, _)) = x11rb::connect(None) else { return };
        let state = x11.intern_atom(false, b"WM_STATE").ok().and_then(|atom| atom.reply().ok());
        let Some(state) = state.map(|reply| reply.atom) else { return };
        for _ in 0..MANAGED.1 {
            let Ok(asked) = x11.get_property(false, id, state, AtomEnum::ANY, 0, 1) else { return };
            match asked.reply() {
                Ok(reply) if reply.value_len > 0 => break,
                Ok(_) => executor.timer(MANAGED.0).await,
                Err(_) => return,
            }
        }
        if let Ok(asked) = x11.configure_window(id, &ConfigureWindowAux::new().x(x).y(y)) {
            let _ = asked.check();
        }
    })
}

#[cfg(not(target_os = "linux"))]
fn put(_: &Window, _: Point<Pixels>, _: &App) -> Task<()> {
    Task::ready(())
}

fn uuid(display: &dyn PlatformDisplay) -> Option<(u64, u64)> {
    display.uuid().ok().map(|id| id.as_u64_pair())
}

fn save(which: Which, window: &Window, cx: &App) {
    if window.is_fullscreen() || !window.is_visible() {
        return;
    }
    let settings = Settings::load();
    let old = which.frame(&settings);
    let mut frame = old.after(which, window.window_bounds());
    if frame.at.is_some() {
        frame.screen = window.display(cx).and_then(|display| uuid(&*display));
    }
    if frame == old {
        return;
    }
    let settings = match which {
        Which::Main => Settings { window: frame, ..settings },
        Which::Files => Settings { files_window: Some(frame), ..settings },
    };
    if let Err(e) = settings.save() {
        eprintln!("{e}");
    }
}

fn grown(size: Size<Pixels>, inset: Pixels) -> Size<Pixels> {
    size + gpui::size(inset * 2., inset * 2.)
}

pub fn close(which: Which, window: &mut Window, cx: &App) {
    save(which, window, cx);
    window.remove_window();
}

pub fn remember<T: 'static>(
    which: Which,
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
            cx.update(|window, cx| save(which, window, cx)).ok();
        });
        drop(pending.replace(task));
    })
    .detach();
    cx.observe_button_layout_changed(window, |_, window, _| window.refresh()).detach();
    let view = cx.weak_entity();
    window.on_window_should_close(cx, move |window, cx| {
        save(which, window, cx);
        !view.update(cx, |view, cx| stays(view, window, cx)).unwrap_or(false)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(width), px(height)))
    }

    #[test]
    fn maximizing_keeps_the_size_to_go_back_to() {
        let frame = Frame::default().after(Which::Main, WindowBounds::Windowed(at(1200., 700.)));
        let kept = Frame { width: 1200, height: 700, maximized: false, ..Frame::default() };
        assert_eq!(frame, kept);
        let frame = frame.after(Which::Main, WindowBounds::Maximized(at(1920., 1080.)));
        assert_eq!(frame, Frame { maximized: true, ..kept });
        assert_eq!(frame.after(Which::Main, WindowBounds::Fullscreen(at(1920., 1080.))), frame);
    }

    #[test]
    fn the_size_fits_the_screen_and_the_minimum() {
        let frame = Frame { width: 3000, height: 10, ..Frame::default() };
        let screen = size(px(1920.), px(1080.));
        assert_eq!(frame.size(Which::Main, Some(screen)), size(px(1920.), px(620.)));
        assert_eq!(frame.size(Which::Main, None), size(px(3000.), px(620.)));
        assert_eq!(frame.size(Which::Files, None), size(px(3000.), px(420.)));
    }

    #[test]
    fn a_files_window_goes_back_to_its_place_only_if_it_is_on_a_screen() {
        let area =
            |x: f32, width: f32| Bounds::new(point(px(x), px(0.)), size(px(width), px(900.)));
        let (left, right) = ((Some((1, 1)), area(0., 1400.)), (Some((2, 2)), area(1400., 1400.)));
        let moved = Bounds::new(point(px(1500.), px(40.)), size(px(800.), px(600.)));
        let frame = Frame::FILES.after(Which::Files, WindowBounds::Windowed(moved));
        assert_eq!(frame.at, Some((1500, 40)));
        let place = |frame: Frame, step, screens: &[Screen]| {
            let placed = frame.place(moved.size, step, screens);
            placed.map(|(ix, b)| (ix, f32::from(b.origin.x), f32::from(b.origin.y)))
        };
        assert_eq!(place(frame, 0., &[left, right]), Some((1, 1500., 40.)));
        assert_eq!(place(frame, STEP, &[left, right]), Some((1, 1536., 76.)));
        assert_eq!(place(frame, 0., &[left]), None, "ese monitor ya no está");
        assert_eq!(place(frame, 0., &[]), None);
        assert_eq!(place(Frame::FILES, 0., &[left]), None);
        let edge = Frame { at: Some((900, 700)), ..frame };
        assert_eq!(place(edge, 0., &[left]), None);
        let edge = Frame { at: Some((900, 500)), ..frame };
        assert_eq!(place(edge, 0., &[left]), Some((0, 600., 300.)), "cabe entera");
        let same = [(Some((1, 1)), area(0., 1400.)), (Some((2, 2)), area(0., 1400.))];
        let second = Frame { at: Some((10, 10)), screen: Some((2, 2)), ..frame };
        assert_eq!(place(second, 0., &same), Some((1, 10., 10.)));
    }
}
