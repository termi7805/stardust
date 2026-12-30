use std::{path::Path, sync::Arc};

use gpui::{
    AnyElement, AnyView, App, Asset, AssetSource, Context, DevicePixels, Div, ElementId,
    FontFeatures, FontWeight, ImageCacheError, Img, MouseButton, Render, RenderImage, Rgba,
    SharedString, Stateful, SvgSize, TextRun, Window, div, font, img, prelude::*, size, svg,
};
use stardust_core::{Backend, DiffStat, Worktree, WorktreeStatus};
use stardust_texts::t;

use crate::{
    agent::{Agent, agent},
    assets::Assets,
    file_icon,
    model::Model,
    talk::{Session, SessionStatus},
    theme::*,
};

pub enum Look {
    Solid(Rgba),
    Soft,
    Ghost,
}

pub fn veil(alpha: f32) -> Rgba {
    Rgba { a: alpha, ..COLOR_BORDER_STRONG }
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    enabled: bool,
) -> Stateful<Div> {
    let label = label.into();
    let base = div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(TEXT)
        .line_height(LINE)
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .aria_label(label.clone())
        .when(!label.is_empty(), |b| b.child(label));
    let base = match look {
        Look::Solid(color) => base
            .bg(color)
            .text_color(COLOR_TEXT_ON_ACCENT)
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |b| b.hover(|s| s.opacity(0.9)).active(|s| s.opacity(0.78))),
        Look::Soft => base
            .bg(veil(0.07))
            .text_color(COLOR_TEXT_PRIMARY)
            .when(enabled, |b| b.hover(|s| s.bg(veil(0.16))).active(|s| s.bg(veil(0.2)))),
        Look::Ghost => base.text_color(COLOR_TEXT_MUTED).when(enabled, |b| {
            b.hover(|s| s.bg(veil(0.1)).text_color(COLOR_TEXT_PRIMARY)).active(|s| s.bg(veil(0.11)))
        }),
    };
    if enabled {
        let ring = match look {
            Look::Solid(_) => COLOR_ACCENT_STARLIGHT,
            _ => COLOR_ACCENT_CERENKOV,
        };
        base.cursor_pointer().tab_index(0).focus_visible(move |s| s.border_color(ring))
    } else {
        base.opacity(0.45)
    }
}

pub fn keeps_focus(button: Stateful<Div>) -> Stateful<Div> {
    button.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

pub fn icon_button(
    id: impl Into<ElementId>,
    name: &'static str,
    label: &'static str,
    look: Look,
    enabled: bool,
) -> Stateful<Div> {
    let color = match look {
        Look::Solid(_) => COLOR_TEXT_ON_ACCENT,
        Look::Soft => COLOR_TEXT_PRIMARY,
        Look::Ghost => COLOR_TEXT_MUTED,
    };
    button(id, "", look, enabled).aria_label(label).w(px(30.)).px_0().child(glyph(name, 16., color))
}

pub fn glyph(name: &'static str, size: f32, color: Rgba) -> impl IntoElement {
    svg().path(name).flex_none().size(px(size)).text_color(color)
}

enum Drawing {}

impl Asset for Drawing {
    type Source = (&'static str, i32);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (name, side): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let bytes = Assets.load(name)?.unwrap_or_default();
            let side = DevicePixels(side);
            let drawing = renderer.parse_svg(&bytes)?;
            Ok(renderer.render_parsed(&drawing, SvgSize::Size(size(side, side)))?)
        }
    }
}

fn drawn(name: impl Fn(i32) -> &'static str + 'static, side: f32) -> Img {
    img(move |window: &mut Window, cx: &mut App| {
        let dots = (f32::from(px(side)) * window.scale_factor()).round() as i32;
        window.use_asset::<Drawing>(&(name(dots), dots), cx)
    })
    .flex_none()
    .size(px(side))
}

pub fn painted(name: &'static str, size: f32) -> AnyElement {
    drawn(move |_| name, size).into_any_element()
}

pub fn file_glyph(path: &Path, size: f32) -> AnyElement {
    match file_icon::of(path) {
        Some(icon) => painted(icon, size),
        None => glyph("file", size, COLOR_TEXT_MUTED).into_any_element(),
    }
}

fn brand_drawing(dots: i32) -> &'static str {
    match dots {
        ..=32 => "dust-mini",
        _ => "dust",
    }
}

pub fn brand(size: f32) -> impl IntoElement {
    drawn(brand_drawing, size)
}

pub fn logo(backend: Backend, size: f32) -> AnyElement {
    let Agent { logo, tint, .. } = agent(backend);
    match tint {
        Some(tint) => glyph(logo, size, tint).into_any_element(),
        None => painted(logo, size),
    }
}

pub fn faded_logo(backend: Backend, size: f32) -> Div {
    let Agent { logo, tint, .. } = agent(backend);
    div().flex_none().opacity(0.5).child(match tint {
        Some(_) => glyph(logo, size, COLOR_TEXT_MUTED).into_any_element(),
        None => drawn(move |_| logo, size).grayscale(true).into_any_element(),
    })
}

pub fn sign(name: &'static str, color: Rgba) -> Div {
    div()
        .flex_none()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .bg(fade(color, 0.14))
        .child(glyph(name, 17., color))
}

pub fn fault(text: &str) -> Div {
    let (title, detail) = text.trim().split_once('\n').unwrap_or((text.trim(), ""));
    let detail = detail.trim();
    let body = div()
        .flex_1()
        .min_w_0()
        .min_h(px(32.))
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .child(div().text_color(COLOR_TEXT_PRIMARY).child(title.to_owned()))
        .when(!detail.is_empty(), |d| {
            d.child(div().text_color(COLOR_TEXT_MUTED).text_size(TEXT).child(detail.to_owned()))
        });
    div()
        .p_3()
        .flex()
        .items_start()
        .gap_3()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .border_color(fade(COLOR_SEMANTIC_FAULT, 0.18))
        .bg(fade(COLOR_SEMANTIC_FAULT, 0.07))
        .child(sign("alert", COLOR_SEMANTIC_FAULT))
        .child(body)
}

pub fn dismiss(id: &'static str) -> Stateful<Div> {
    icon_button(id, "close", t!(common.close), Look::Ghost, true)
}

pub fn badge(label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_none()
        .px_2()
        .rounded_full()
        .bg(fade(color, 0.14))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.into())
}

pub fn dot(color: Rgba) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(color)
}

pub fn keys(keys: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(SMALL)
        .font_weight(FontWeight::NORMAL)
        .text_color(COLOR_SYNTAX_COMMENT)
        .child(keys.into())
}

pub fn heading(label: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::MEDIUM).text_color(COLOR_TEXT_MUTED).child(label.into())
}

pub fn placeholder(text: impl Into<SharedString>) -> Div {
    div()
        .size_full()
        .p_6()
        .flex()
        .items_center()
        .justify_center()
        .font_family(sans())
        .text_size(TEXT)
        .text_color(COLOR_TEXT_MUTED)
        .child(text.into())
}

pub fn card() -> Div {
    div()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .border_color(COLOR_BORDER_SUBTLE)
        .bg(COLOR_SURFACE_PANEL)
}

pub fn floating() -> Div {
    div()
        .rounded(px(RADIUS_MATRIX_CARD))
        .border_1()
        .border_color(COLOR_BORDER_STRONG)
        .bg(COLOR_SURFACE_ELEVATED)
        .shadow_xl()
}

pub fn row(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(px(32.))
        .flex_none()
        .px_2p5()
        .flex()
        .items_center()
        .gap_2p5()
        .rounded(px(RADIUS_BADGE))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .when(active, |d| d.bg(veil(0.11)))
        .when(!active, |d| d.hover(|s| s.bg(veil(0.05))))
        .cursor_pointer()
}

pub fn look(model: &Model, session: &Session) -> (&'static str, Rgba) {
    match model.setup_waits(session.id) {
        true => (t!(setup.asks), COLOR_SEMANTIC_CHECKPOINT),
        false => session_look(session),
    }
}

fn session_look(session: &Session) -> (&'static str, Rgba) {
    match session.status {
        _ if session.archived => (t!(session.archived), COLOR_SYNTAX_COMMENT),
        SessionStatus::Working => (t!(session.working), COLOR_SEMANTIC_RUNNING),
        SessionStatus::Done => (t!(session.your_turn), COLOR_SEMANTIC_VERIFIED),
        SessionStatus::Stopped => (t!(session.stopped), COLOR_TEXT_MUTED),
        SessionStatus::Failed => (t!(turn.failed), COLOR_SEMANTIC_FAULT),
        SessionStatus::Limit => (t!(turn.limit), COLOR_SEMANTIC_CHECKPOINT),
    }
}

pub fn worktree_look(worktree: &Worktree) -> (&'static str, Rgba) {
    match worktree.status {
        WorktreeStatus::Pending => (t!(worktree.pending), COLOR_SYNTAX_COMMENT),
        WorktreeStatus::Free if worktree.unsaved => {
            (t!(worktree.unsaved), COLOR_SEMANTIC_CHECKPOINT)
        }
        WorktreeStatus::Free => (t!(worktree.free), COLOR_SEMANTIC_VERIFIED),
        WorktreeStatus::Busy => (t!(worktree.busy), COLOR_SEMANTIC_RUNNING),
        WorktreeStatus::Saving => (t!(worktree.saving), COLOR_SEMANTIC_RUNNING),
        WorktreeStatus::Delivering => (t!(worktree.delivering), COLOR_SEMANTIC_RUNNING),
        WorktreeStatus::Retiring => (t!(worktree.retiring), COLOR_SEMANTIC_RUNNING),
        WorktreeStatus::Retired => (t!(worktree.retired), COLOR_SYNTAX_COMMENT),
    }
}

pub fn files(diff: DiffStat) -> Option<String> {
    match diff.files {
        0 => None,
        n => Some(t!(common.files, n = n)),
    }
}

pub fn warning(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .p_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(RADIUS_NODE_CARD))
        .bg(fade(COLOR_SEMANTIC_FAULT, 0.1))
        .child(sign("alert", COLOR_SEMANTIC_FAULT))
        .child(div().flex_1().min_w_0().child(text.into()))
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        floating()
            .rounded(px(RADIUS_BADGE))
            .px_2()
            .py_1()
            .font_family(sans())
            .text_size(SMALL)
            .text_color(COLOR_TEXT_PRIMARY)
            .child(self.0.clone())
    }
}

pub fn tip_view(text: SharedString, cx: &mut App) -> AnyView {
    cx.new(|_| Tip(text)).into()
}

pub fn short_path(path: &Path) -> String {
    match std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub fn even() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

pub fn muted() -> Div {
    div().text_color(COLOR_TEXT_MUTED)
}

pub fn boxed() -> Div {
    div().p_3().rounded(px(RADIUS_PANEL_CONTROL)).bg(COLOR_SURFACE_PANEL)
}

pub fn tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    button(id, label, Look::Ghost, true)
        .when(active, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
}

pub fn menu(width: f32) -> Div {
    floating()
        .key_context("Menu")
        .w(px(width))
        .occlude()
        .text_size(TEXT)
        .line_height(LINE)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .rounded(px(RADIUS_NODE_CARD))
}

pub fn option(id: impl Into<ElementId>, active: bool, ready: bool) -> Stateful<Div> {
    row(id, active).text_color(if ready { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED })
}

pub fn text_width(text: &str, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: font(sans()),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    units(
        window
            .text_system()
            .shape_line(text.to_owned().into(), px(TYPOGRAPHY_TITLE_SIZE_PX), &[run], None)
            .width,
    )
}

pub fn chip(
    id: &'static str,
    icon: impl IntoElement,
    label: impl Into<SharedString>,
    open: bool,
) -> Stateful<Div> {
    let label = label.into();
    button(id, "", Look::Ghost, true)
        .aria_label(label.clone())
        .max_w_full()
        .px_2()
        .when(open, |b| b.bg(veil(0.09)).text_color(COLOR_TEXT_PRIMARY))
        .child(icon)
        .child(div().min_w_0().truncate().child(label))
        .child(glyph("chevron", 14., COLOR_TEXT_MUTED))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub fn waiting_card() -> Div {
    div()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .border_color(fade(COLOR_SEMANTIC_CHECKPOINT, 0.4))
        .bg(fade(COLOR_SEMANTIC_CHECKPOINT, 0.07))
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    #[test]
    fn every_size_of_the_logo_has_its_drawing() {
        for dots in [16, 20, 25, 30, 40, 112] {
            let name = super::brand_drawing(dots);
            assert!(crate::assets::Assets.load(name).unwrap().is_some(), "{name}");
        }
    }
}
