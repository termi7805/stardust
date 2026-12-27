use gpui::{AnyElement, Context, Div, Entity, FontWeight, Rgba, Stateful, Window, div, prelude::*};

use super::{NewProject, NewSession, act, comets::Comets, watch, welcome::sky, widgets::*};
use crate::{
    model::{Changes, Model, View},
    scale,
    text::now_ms,
    theme::*,
};
use stardust_core::Project;
use stardust_texts::t;

const CARD_W: f32 = 244.;
const GAP: f32 = 12.;

pub struct Home {
    model: Entity<Model>,
    comets: Entity<Comets>,
    greeting: usize,
    shown: bool,
}

fn greeting(ix: usize) -> &'static str {
    let all = [
        t!(home.greeting_1),
        t!(home.greeting_2),
        t!(home.greeting_3),
        t!(home.greeting_4),
        t!(home.greeting_5),
        t!(home.greeting_6),
        t!(home.greeting_7),
        t!(home.greeting_8),
        t!(home.greeting_9),
        t!(home.greeting_10),
        t!(home.greeting_11),
        t!(home.greeting_12),
    ];
    all[ix % all.len()]
}

impl Home {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::PROJECTS | Changes::SESSIONS, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                let shown = model.read(cx).view == View::Home;
                if shown && !this.shown {
                    this.greeting = this.greeting.wrapping_add(1);
                    cx.notify();
                }
                this.shown = shown;
            }
        })
        .detach();
        let comets = cx.new(|cx| Comets::new(model.clone(), window, cx));
        Self { model, comets, greeting: now_ms() as usize, shown: false }
    }

    fn project(&self, project: &Project, open: usize) -> AnyElement {
        let (model, id) = (self.model.clone(), project.id);
        let sessions = match open {
            0 => None,
            n => Some(t!(common.sessions, n = n)),
        };
        tile(("project", id.0))
            .bg(COLOR_SURFACE_PANEL)
            .border_color(COLOR_BORDER_SUBTLE)
            .aria_label(project.name.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(glyph("folder", 16., COLOR_ACCENT_CERENKOV))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(project.name.clone()),
                    )
                    .children(sessions.map(|s| muted().flex_none().text_size(SMALL).child(s))),
            )
            .child(muted().truncate().text_size(SMALL).child(short_path(&project.repo)))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.show(View::Project(id))))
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

fn action(
    id: &'static str,
    (icon, color): (&'static str, Rgba),
    label: &'static str,
    look: Look,
) -> Stateful<Div> {
    button(id, "", look, true)
        .h(px(38.))
        .px_4()
        .aria_label(label)
        .child(glyph(icon, 16., color))
        .child(label)
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("home-scroll", window, cx);
        let model = self.model.read(cx);
        let project = |p| self.project(p, model.sessions_of(Some(p.id)).count());
        let tiles: Vec<_> = model.projects.iter().map(project).collect();
        let start = action(
            "start",
            ("plus", COLOR_TEXT_ON_ACCENT),
            t!(nav.new_session),
            Look::Solid(COLOR_ACCENT_CERENKOV),
        )
        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx));
        let add = action("add", ("folder", COLOR_ACCENT_CERENKOV), t!(nav.new_project), Look::Soft)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx));
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .children(sky())
            .child(self.comets.clone())
            .child(
                div().id("home").size_full().track_scroll(&scroll).overflow_y_scroll().child(
                    div()
                        .min_h_full()
                        .py_8()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(brand(44.))
                        .child(
                            div()
                                .mt_4()
                                .mb_6()
                                .text_size(px(26.))
                                .line_height(px(34.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .px_4()
                                .text_center()
                                .child(greeting(self.greeting)),
                        )
                        .child(div().flex().gap_3().child(start).child(add))
                        .when(!tiles.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt_12()
                                    .w(px(CARD_W * 3. + GAP * 2.))
                                    .max_w(gpui::relative(0.95))
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(heading(t!(nav.projects)))
                                    .child(div().flex().flex_wrap().gap(px(GAP)).children(tiles)),
                            )
                        }),
                ),
            )
    }
}
