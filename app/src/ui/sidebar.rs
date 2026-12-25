use std::{collections::BTreeSet, time::Duration};

use gpui::{
    Action, Context, Div, Entity, FontWeight, Rgba, Stateful, Task, Transformation, Window, div,
    percentage, prelude::*, px, svg,
};
use stardust_core::{Job, Project, ProjectId, SessionId};
use stardust_texts::t;

use super::{
    NewProject, NewSession, ShowFiles, ShowHome, ShowSettings, ShowWork, act, watch, widgets::*,
};
use crate::{
    model::{Changes, Model, View},
    settings::Settings,
    talk::Session,
    text::live,
    theme::*,
};

const MAX_DONE: usize = 12;
const MAX_SUBAGENTS: usize = 3;
const TICK: Duration = Duration::from_millis(125);
const STEPS: u8 = 10;

pub struct Sidebar {
    model: Entity<Model>,
    archived: bool,
    folded: BTreeSet<ProjectId>,
    quiet: BTreeSet<SessionId>,
    whole: BTreeSet<SessionId>,
    step: u8,
    next: Option<Task<()>>,
}

fn toggle(set: &mut BTreeSet<SessionId>, id: SessionId) {
    if !set.remove(&id) {
        set.insert(id);
    }
}

fn section(name: &'static str) -> Div {
    div().flex_none().flex().flex_col().gap_0p5().child(
        div()
            .px_2p5()
            .pb_1()
            .text_size(SMALL)
            .text_color(COLOR_SYNTAX_COMMENT)
            .font_weight(FontWeight::MEDIUM)
            .child(name),
    )
}

fn place(
    (id, name): (&'static str, &'static str),
    label: &'static str,
    shortcut: &'static str,
    active: bool,
    action: impl Action,
) -> Stateful<Div> {
    let color = if active { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
    row(id, active)
        .aria_label(label)
        .child(glyph(name, 16., color))
        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
        .child(keys(shortcut))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

impl Sidebar {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::JOBS | Changes::PROJECTS | Changes::SESSIONS | Changes::VIEW, cx);
        let folded = Settings::load().folded;
        let (quiet, whole) = Default::default();
        Self { model, archived: false, folded, quiet, whole, step: 0, next: None }
    }

    fn fold(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if !self.folded.remove(&project) {
            self.folded.insert(project);
        }
        let model = self.model.read(cx);
        if model.online() {
            self.folded.retain(|id| model.project(*id).is_some());
        }
        let settings = Settings { folded: self.folded.clone(), ..Settings::load() };
        if let Err(e) = settings.save() {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
        cx.notify();
    }

    fn session(&self, session: &Session, active: bool, cx: &Context<Self>) -> Div {
        let (model, id) = (self.model.clone(), session.id);
        let (count, folded) = (session.subagents.len(), self.quiet.contains(&id));
        let row = row(("session", id.0), active)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_session(id)))
            .child(dot(session_look(session).1))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
                    .flex_1()
                    .child(session.title.clone()),
            )
            .when(folded && count > 0, |d| {
                d.child(muted().text_size(SMALL).child(count.to_string()))
            })
            .when(count > 0, |d| {
                let (icon, label) = match folded {
                    true => ("chevron", t!(nav.unfold_subagents)),
                    false => ("chevron-up", t!(nav.fold_subagents)),
                };
                d.child(
                    icon_button(("fold-session", id.0), icon, label, Look::Ghost, true)
                        .size(px(22.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            toggle(&mut this.quiet, id);
                            cx.notify();
                        })),
                )
            })
            .child(logo(session.engine.backend, 13.));
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(row)
            .when(count > 0 && !folded, |d| d.child(self.subagents(session, cx)))
    }

    fn spins(&self, model: &Model) -> bool {
        model.sessions.iter().any(|s| !s.subagents.is_empty() && !self.quiet.contains(&s.id))
    }

    fn spin(&mut self, cx: &mut Context<Self>) {
        self.next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK).await;
            this.update(cx, |this, cx| {
                this.next = None;
                this.step = (this.step + 1) % STEPS;
                cx.notify();
            })
            .ok();
        }));
    }

    fn subagents(&self, session: &Session, cx: &Context<Self>) -> Stateful<Div> {
        let (id, all) = (session.id, &session.subagents);
        let whole = self.whole.contains(&id);
        let turn = Transformation::rotate(percentage(f32::from(self.step) / f32::from(STEPS)));
        let more = all.len().saturating_sub(MAX_SUBAGENTS);
        let shown = if whole { all.len() } else { MAX_SUBAGENTS };
        let open = self.model.read(cx).open.as_ref().filter(|open| open.id == id);
        let open = open.and_then(|open| open.inside.first()).map(|inside| &inside.id);
        let line = |name: (&'static str, usize), on| row(name, on).h(px(26.)).text_size(SMALL);
        div()
            .id(("subagents", id.0))
            .ml(px(18.))
            .flex()
            .flex_col()
            .children(all.iter().take(shown).enumerate().map(|(ix, subagent)| {
                let (model, step) = (self.model.clone(), subagent.id.clone());
                let detail = match subagent.detail.is_empty() {
                    true => t!(tool.subagent).to_owned(),
                    false => subagent.detail.clone(),
                };
                line(("subagent", ix), open == Some(&subagent.id))
                    .on_click(move |_, _, cx| {
                        act(&model, cx, |m| m.open_subagent(id, step.clone()))
                    })
                    .child(
                        svg()
                            .path("wait")
                            .flex_none()
                            .size(px(12.))
                            .text_color(COLOR_ACCENT_CERENKOV)
                            .with_transformation(turn),
                    )
                    .child(muted().flex_1().min_w_0().truncate().child(detail))
            }))
            .when(more > 0, |d| {
                let text = match whole {
                    true => t!(nav.fewer_subagents).to_owned(),
                    false => t!(nav.more_subagents, count = more),
                };
                d.child(
                    line(("more-subagents", 0), false)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            toggle(&mut this.whole, id);
                            cx.notify();
                        }))
                        .child(muted().pl(px(22.)).child(text)),
                )
            })
    }

    fn project(&self, project: &Project, model: &Model, cx: &Context<Self>) -> Div {
        let (target, id) = (self.model.clone(), project.id);
        let folded = self.folded.contains(&id);
        let count = model.sessions_of(Some(id)).count();
        let inside = model.sessions_of(Some(id)).any(|s| model.on(View::Session(s.id)));
        let active = model.on(View::Project(id)) || (folded && inside);
        let color = if active { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let sessions =
            model.sessions_of(Some(id)).map(|s| self.session(s, model.on(View::Session(s.id)), cx));
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                row(("project", id.0), active)
                    .on_click(move |_, _, cx| act(&target, cx, |m| m.show(View::Project(id))))
                    .child(glyph("folder", 16., color))
                    .child(div().flex_1().min_w_0().truncate().child(project.name.clone()))
                    .when(folded && count > 0, |d| {
                        d.child(muted().text_size(SMALL).child(count.to_string()))
                    })
                    .when(count > 0, |d| {
                        let (icon, label) = match folded {
                            true => ("chevron", t!(nav.unfold)),
                            false => ("chevron-up", t!(nav.fold)),
                        };
                        d.child(
                            icon_button(("fold", id.0), icon, label, Look::Ghost, true)
                                .size(px(22.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.fold(id, cx);
                                })),
                        )
                    }),
            )
            .children(sessions.filter(|_| !folded).map(|s| s.ml(px(18.))))
    }

    fn job(&self, wf: &Job, color: Rgba, active: bool) -> Stateful<Div> {
        let (model, id) = (self.model.clone(), wf.id);
        row(("job", id.0), active)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_job(id)))
            .child(dot(color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
                    .child(wf.spec.name.clone()),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = !window.is_window_active() || cx.reduce_motion();
        if self.next.is_none() && !still && self.spins(self.model.read(cx)) {
            self.spin(cx);
        }
        let model = self.model.read(cx);
        let sessions: Vec<_> = model
            .sessions_of(None)
            .map(|s| self.session(s, model.on(View::Session(s.id)), cx))
            .collect();
        let archived: Vec<_> = model
            .archived_of(None)
            .map(|s| self.session(s, model.on(View::Session(s.id)), cx))
            .collect();
        let pending = model.pending();
        let projects: Vec<_> = model.projects.iter().map(|p| self.project(p, model, cx)).collect();
        let add = icon_button("new-project", "plus", t!(nav.new_project), Look::Ghost, true)
            .size(px(24.))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx));
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .pr_1()
            .child(section(t!(nav.projects)))
            .child(add);
        let open = !model.viewing && matches!(model.view, View::Job(_) | View::Graph);
        let active = |wf: &Job| open && model.active == Some(wf.id);
        let groups = model.groups();
        let running = groups.running.iter().map(|w| (*w, job_color(w))).collect();
        let done = groups.done.iter().take(MAX_DONE);
        let done = done.map(|w| (*w, COLOR_SEMANTIC_VERIFIED)).collect();
        let sections: [(&str, Vec<(&Job, Rgba)>); 2] =
            [(t!(job.running), running), (t!(nav.finished), done)];
        let sections = sections.into_iter().filter(|(_, jobs)| !jobs.is_empty());
        div()
            .size_full()
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(place(
                        ("home", "home"),
                        t!(nav.home),
                        "Ctrl H",
                        model.on(View::Home),
                        ShowHome,
                    ))
                    .child(place(
                        ("new", "plus"),
                        t!(nav.new_session),
                        "Ctrl N",
                        model.on(View::NewSession),
                        NewSession,
                    ))
                    .child(
                        place(
                            ("work", "work"),
                            t!(nav.work),
                            if pending > 0 { "" } else { "Ctrl T" },
                            model.on(View::Work),
                            ShowWork,
                        )
                        .when(pending > 0, |d| {
                            d.child(
                                badge(pending.to_string(), COLOR_ACCENT_CERENKOV).text_size(SMALL),
                            )
                        }),
                    )
                    .child(place(
                        ("files", "files"),
                        t!(nav.files),
                        "Ctrl E",
                        model.viewing,
                        ShowFiles,
                    )),
            )
            .child(
                div()
                    .id("jobs")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(div().flex().flex_col().gap_0p5().child(title).children(projects))
                    .when(!sessions.is_empty() || !archived.is_empty(), |d| {
                        let toggle = (!archived.is_empty()).then(|| {
                            let icon = if self.archived { "chevron-up" } else { "chevron" };
                            row("archived", false)
                                .text_size(SMALL)
                                .text_color(COLOR_TEXT_MUTED)
                                .child(t!(project.archived, n = archived.len()))
                                .child(glyph(icon, 12., COLOR_TEXT_MUTED))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archived = !this.archived;
                                    cx.notify();
                                }))
                        });
                        let shown = archived.into_iter().filter(|_| self.archived);
                        d.child(
                            section(t!(nav.sessions))
                                .children(sessions)
                                .children(toggle)
                                .children(shown),
                        )
                    })
                    .children(sections.map(|(name, jobs)| {
                        section(name).children(
                            jobs.into_iter().map(|(wf, color)| self.job(wf, color, active(wf))),
                        )
                    })),
            )
            .child(div().flex_none().child(place(
                ("settings", "settings"),
                t!(nav.settings),
                "Ctrl ,",
                model.on(View::Settings),
                ShowSettings,
            )))
    }
}
