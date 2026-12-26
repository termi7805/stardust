use gpui::{Context, Entity, Window, div, prelude::*, px};
use stardust_core::{ProjectTask, TaskKind, TaskStatus};
use stardust_texts::t;

use super::{act, conversation::TEXT_W, watch, widgets::*};
use crate::{
    model::{Changes, DockTab, Model, View},
    theme::*,
};

pub struct SetupPanel {
    model: Entity<Model>,
}

impl SetupPanel {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::DOCK | Changes::STATUS | Changes::VIEW | Changes::PROJECTS, cx);
        Self { model }
    }
}

fn title(task: &ProjectTask) -> String {
    match &task.status {
        TaskStatus::Running => t!(setup.working).into(),
        TaskStatus::Stopping => t!(setup.stopping).into(),
        TaskStatus::Ended { code: Some(code) } => t!(setup.failed_code, code = code),
        TaskStatus::Failed { failure } => {
            format!("{}: {}", t!(setup.failed), stardust_texts::failure(failure))
        }
        TaskStatus::Ended { code: None } | TaskStatus::Stopped => t!(setup.failed).into(),
    }
}

impl Render for SetupPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let View::Session(session) = model.view else { return div() };
        let task = model.task(session, TaskKind::Setup);
        let Some(task) = task.filter(|task| task.alive() || task.waits) else { return div() };
        let (online, waits) = (model.online(), task.waits);
        let command = match waits {
            true => model.command(session, TaskKind::Setup).map(str::to_owned),
            false => Some(task.command.clone()),
        };
        let seen = model.dock() == Some(DockTab::Setup);
        let (icon, color) = match waits {
            true => ("alert", COLOR_ACCENT_STARLIGHT),
            false => ("running", COLOR_ACCENT_CERENKOV),
        };
        let does = |id, label, look, enabled, run: fn(&mut Model, _)| {
            let model = self.model.clone();
            button(id, label, look, enabled).on_click(move |_, _, cx| {
                if enabled {
                    act(&model, cx, |m| run(m, session));
                }
            })
        };
        let see = does("see-setup", t!(setup.see), Look::Ghost, true, |m, _| {
            m.show_dock(Some(DockTab::Setup))
        });
        let again = does(
            "setup-again",
            t!(setup.again),
            Look::Soft,
            online && command.is_some(),
            |m, session| m.start_task(session, TaskKind::Setup),
        );
        let skip = does("skip-setup", t!(setup.skip), Look::Soft, online, Model::skip_setup);
        let mono =
            |text: String| muted().truncate().font_family(mono()).text_size(SMALL).child(text);
        let text = div()
            .flex_1()
            .min_w(px(220.))
            .flex()
            .flex_col()
            .child(div().child(title(task)))
            .when(waits, |d| d.child(muted().text_size(SMALL).child(t!(setup.waits))))
            .children(command.map(mono));
        let does = div().flex_none().ml_auto().flex().gap_2().when(!seen, |d| d.child(see));
        let does = does.when(waits, |d| d.child(again).child(skip));
        let sign = div().flex_none().h(LINE).flex().items_center();
        let panel = card()
            .w_full()
            .max_w(px(TEXT_W))
            .pl_4()
            .pr_2()
            .py_2()
            .flex()
            .items_start()
            .gap_2()
            .text_size(TEXT)
            .line_height(LINE)
            .child(sign.child(glyph(icon, 15., color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(text)
                    .child(does),
            );
        div().flex_none().w_full().flex().justify_center().px_6().pt_2().child(panel)
    }
}
