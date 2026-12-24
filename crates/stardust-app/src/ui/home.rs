//! El punto de partida dentro de la app: empezar una sesión o elegir en qué proyecto.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, SharedString, Stateful, Window, div, prelude::*,
    px, svg,
};

use super::{NewSession, act, session_start::SessionStart, welcome::sky, widgets::*};
use crate::{
    model::{Model, View},
    theme::*,
};

const CARD_W: f32 = 244.;
const GAP: f32 = 12.;

pub struct Home {
    model: Entity<Model>,
    /// Sabe los proyectos recientes, y es quien abre la sesión.
    start: Entity<SessionStart>,
}

impl Home {
    pub fn new(model: Entity<Model>, start: Entity<SessionStart>, cx: &mut Context<Self>) -> Self {
        cx.observe(&start, |_, _, cx| cx.notify()).detach();
        Self { model, start }
    }

    /// Va a «Nueva sesión» con ese proyecto, o para elegir otra carpeta.
    fn begin(&self, repo: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| {
            m.read_backends();
            m.show(View::NewSession);
        });
        self.start.update(cx, |start, cx| start.begin(repo, window, cx));
    }

    fn project(&self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let repo = path.to_owned();
        tile(SharedString::from(repo.clone()))
            .bg(COLOR_SURFACE_PANEL)
            .border_color(COLOR_BORDER_SUBTLE)
            .aria_label(name.to_owned())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(glyph("folder", 16., COLOR_ACCENT_CERENKOV))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    ),
            )
            .child(muted().truncate().text_size(SMALL).child(shorten_home(folder)))
            .on_click(
                cx.listener(move |this, _, window, cx| this.begin(Some(repo.clone()), window, cx)),
            )
            .into_any_element()
    }
}

fn tile(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .w(px(CARD_W))
        .h(px(76.))
        .px_4()
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .rounded(px(RADIUS_NODE_CARD))
        .border_1()
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
        .cursor_pointer()
}

/// `/home/ana/proyectos` como `~/proyectos`.
fn shorten_home(path: &str) -> String {
    let home = std::env::home_dir();
    match home.as_deref().and_then(|h| h.to_str()).and_then(|h| path.strip_prefix(h)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recent = self.start.read(cx).recent().to_vec();
        let mut tiles: Vec<_> = recent.iter().map(|path| self.project(path, cx)).collect();
        tiles.push(
            tile("add")
                .items_center()
                .border_dashed()
                .border_color(COLOR_BORDER_STRONG)
                .text_color(COLOR_TEXT_MUTED)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(glyph("plus", 15., COLOR_TEXT_MUTED))
                        .child("Otra carpeta"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.begin(None, window, cx)))
                .into_any_element(),
        );
        let start = button("start", "", Look::Solid(COLOR_ACCENT_CERENKOV), true)
            .h(px(38.))
            .px_4()
            .aria_label("Nueva sesión")
            .child(glyph("plus", 16., COLOR_TEXT_ON_ACCENT))
            .child("Nueva sesión")
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx));
        div().relative().size_full().overflow_hidden().children(sky()).child(
            div().id("home").size_full().overflow_y_scroll().child(
                div()
                    .min_h_full()
                    .py_8()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(svg().path("dust").size(px(44.)).text_color(COLOR_ACCENT_CERENKOV))
                    .child(
                        div()
                            .mt_4()
                            .mb_6()
                            .text_size(px(26.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("¿Qué construimos hoy?"),
                    )
                    .child(start)
                    .child(
                        div()
                            .mt_12()
                            .w(px(CARD_W * 3. + GAP * 2.))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(muted().font_weight(FontWeight::MEDIUM).child("Proyectos"))
                            .child(div().flex().flex_wrap().gap(px(GAP)).children(tiles)),
                    ),
            ),
        )
    }
}
