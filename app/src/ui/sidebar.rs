use std::{cell::Cell, cmp::Reverse, collections::BTreeSet, rc::Rc, time::Duration};

use gpui::{
    Action, AnyElement, Context, Div, Entity, FocusHandle, Focusable, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, Subscription, Task, Transformation,
    Window, canvas, div, percentage, prelude::*, svg,
};
use stardust_core::{
    Job, JobStatus, Project, ProjectId, SessionId,
    run::{Id, RunId},
};
use stardust_texts::t;

use super::{
    Confirm, Dismiss, NewProject, NewSession, ShowFiles, ShowHome, ShowSettings, ShowWork, act,
    context_menu::{Closed, ContextMenu, OpenMenu},
    drag::takes,
    external,
    input::TextInput,
    manager::{Manager, Renaming},
    modes,
    phases::{dots, elapsed},
    shortcuts::shortcut,
    tray::{BringFiles, To},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Model, View, program},
    scale,
    settings::Settings,
    talk::Session,
    text::{NAME_CHARS, clean, live},
    theme::*,
};

mod watched;

const MAX_DONE: usize = 3;
const MAX_SUBAGENTS: usize = 3;
const TICK: Duration = Duration::from_millis(125);
const STEPS: u8 = 10;

#[derive(Clone, PartialEq)]
struct Target {
    session: SessionId,
    subagent: Option<Id>,
}

struct Menu {
    target: Target,
    menu: Entity<ContextMenu>,
    _closed: Subscription,
}

struct Naming {
    session: SessionId,
    input: Entity<TextInput>,
    back: Option<FocusHandle>,
    _left: Subscription,
}

pub struct Sidebar {
    model: Entity<Model>,
    manager: Entity<Manager>,
    menu: Option<Menu>,
    naming: Option<Naming>,
    archived: bool,
    outside: bool,
    closed: BTreeSet<u32>,
    folded: BTreeSet<ProjectId>,
    quiet: BTreeSet<SessionId>,
    whole: BTreeSet<SessionId>,
    past: BTreeSet<Option<ProjectId>>,
    step: u8,
    next: Option<Task<()>>,
}

fn on(model: &Model, wf: &Job) -> bool {
    model.on(View::Workflow) && model.active == Some(wf.id)
}

fn toggle<T: Ord>(set: &mut BTreeSet<T>, id: T) {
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
    shortcut: SharedString,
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

fn brings(row: Stateful<Div>, to: To) -> Stateful<Div> {
    takes(row, 0.2, move |paths, window, cx| {
        window.dispatch_action(Box::new(BringFiles { to: to.clone(), paths }), cx);
    })
}

impl Sidebar {
    pub fn new(
        model: Entity<Model>,
        manager: Entity<Manager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mask = Changes::JOBS | Changes::PROJECTS | Changes::SESSIONS | Changes::VIEW;
        watch(&model, mask | Changes::CLOCK, cx);
        cx.subscribe_in(&manager, window, |this, _, ask: &Renaming, window, cx| {
            this.rename(ask.0, window, cx);
        })
        .detach();
        cx.subscribe_in(&model, window, |this, model, changes: &Changes, window, cx| {
            let gone = |naming: &Naming| model.read(cx).session(naming.session).is_none();
            if changes.intersects(Changes::SESSIONS) && this.naming.as_ref().is_some_and(gone) {
                this.stop_naming(window, cx);
                act(&this.model, cx, |m| m.fail(live!(session.no_longer)));
            }
        })
        .detach();
        let folded = Settings::load().folded;
        let (quiet, whole, past) = Default::default();
        Self {
            model,
            manager,
            menu: None,
            naming: None,
            archived: false,
            outside: false,
            closed: BTreeSet::new(),
            folded,
            quiet,
            whole,
            past,
            step: 0,
            next: None,
        }
    }

    fn show_menu(
        &mut self,
        target: Target,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = target.session;
        let groups = self.manager.update(cx, |manager, cx| match &target.subagent {
            Some(step) => manager.subagent_choices(id, step, cx),
            None => manager.choices(id, |_| true, cx),
        });
        let menu = ContextMenu::open(at, groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some(Menu { target, menu, _closed: closed });
        cx.notify();
    }

    fn managed(&self, row: Stateful<Div>, target: Target, cx: &Context<Self>) -> Stateful<Div> {
        let spot = Rc::new(Cell::new(Point::default()));
        let (seen, same) = (spot.clone(), target.clone());
        let mark = canvas(move |bounds, _, _| seen.set(bounds.center()), |_, _, _, _| {});
        let chosen = self.menu.as_ref().is_some_and(|menu| menu.target == target);
        row.relative()
            .when(chosen, |d| d.border_color(COLOR_BORDER_STRONG))
            .child(mark.absolute().inset_0())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.show_menu(target.clone(), ev.position, window, cx);
                }),
            )
            .on_action(cx.listener(move |this, _: &OpenMenu, window, cx| {
                this.show_menu(same.clone(), spot.get(), window, cx);
            }))
    }

    fn rename(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.model.read(cx).session(id) else { return };
        let title = session.title.clone();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(|| t!(common.name), 1, cx).bare();
            let all = 0..title.len();
            input.set_text(title, cx);
            input.select(all, cx);
            input
        });
        let focus = input.focus_handle(cx);
        let back = window.focused(cx);
        window.focus(&focus, cx);
        let left = cx.on_blur(&focus, window, |this, window, cx| {
            if window.is_window_active() {
                this.naming = None;
                cx.notify();
            }
        });
        self.naming = Some(Naming { session: id, input, back, _left: left });
        cx.notify();
    }

    fn stop_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.naming.take().and_then(|naming| naming.back) {
            window.focus(&back, cx);
        }
        cx.notify();
    }

    fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Naming { session: id, input, .. }) = &self.naming else { return };
        let (id, title) = (*id, input.read(cx).text().trim().to_owned());
        let old = self.model.read(cx).session(id).map(|session| &session.title);
        let idle = title.is_empty() || old == Some(&title);
        if idle || act(&self.model, cx, |m| m.retitle(id, title)) {
            self.stop_naming(window, cx);
        }
    }

    fn field(&self, id: SessionId, cx: &Context<Self>) -> Option<Div> {
        let naming = self.naming.as_ref().filter(|naming| naming.session == id)?;
        Some(
            div()
                .key_context("Menu")
                .on_action(
                    cx.listener(|this, _: &Confirm, window, cx| this.commit_name(window, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &Dismiss, window, cx| this.stop_naming(window, cx)),
                )
                .flex_1()
                .min_w_0()
                .px_1()
                .rounded(px(RADIUS_BADGE))
                .bg(COLOR_SURFACE_VOID)
                .border_1()
                .border_color(COLOR_ACCENT_CERENKOV)
                .child(naming.input.clone()),
        )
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
        let mode = self.model.read(cx).held(id).map(|held| held.mode);
        let row = row(("session", id.0), active).child(dot(look(self.model.read(cx), session).1));
        let row = match self.field(id, cx) {
            Some(field) => row.child(field),
            None => self
                .managed(brings(row, To::Session(id)), Target { session: id, subagent: None }, cx)
                .on_click(move |_, _, cx| act(&model, cx, |m| m.open_session(id)))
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
                .children(mode.and_then(|mode| modes::sign(("mode-sign", id.0), mode)))
                .child(logo(session.engine.backend, 13.)),
        };
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(row)
            .when(count > 0 && !folded, |d| d.child(self.subagents(session, cx)))
    }

    fn spins(&self, model: &Model) -> bool {
        self.watched_spins(model)
            || model.sessions.iter().any(|s| !s.subagents.is_empty() && !self.quiet.contains(&s.id))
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
                let target = Target { session: id, subagent: Some(subagent.id.clone()) };
                self.managed(line(("subagent", ix), open == Some(&subagent.id)), target, cx)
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
        let count = model.sessions_of(Some(id)).count() + model.jobs_of(Some(id)).count();
        let inside = model.sessions_of(Some(id)).any(|s| model.on(View::Session(s.id)))
            || model.jobs_of(Some(id)).any(|wf| on(model, wf));
        let active = model.on(View::Project(id)) || (folded && inside);
        let color = if active { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let (jobs, more) = self.jobs(Some(id), model, cx);
        let sessions = model.sessions_of(Some(id)).map(|s| {
            let row = self.session(s, model.on(View::Session(s.id)), cx);
            (s.created_at, row)
        });
        let mut runs: Vec<_> = sessions.chain(jobs).collect();
        runs.sort_by_key(|(at, _)| Reverse(*at));
        let runs = runs.into_iter().map(|(_, row)| row).chain(more);
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                brings(row(("project", id.0), active), To::New(project.repo.clone()))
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
            .children(runs.filter(|_| !folded).map(|run| run.ml(px(18.))))
    }

    fn jobs(
        &self,
        project: Option<ProjectId>,
        model: &Model,
        cx: &Context<Self>,
    ) -> (Vec<(u64, Div)>, Option<Div>) {
        let whole = self.past.contains(&project);
        let mut done = 0;
        let mut rows = vec![];
        for wf in model.jobs_of(project) {
            let ended = wf.status() == JobStatus::Completed;
            done += usize::from(ended);
            if !ended || whole || done <= MAX_DONE || on(model, wf) {
                rows.push((wf.created_at, self.job(wf, on(model, wf))));
            }
        }
        let more = done.saturating_sub(MAX_DONE);
        let more = (more > 0).then(|| {
            let text = match whole {
                true => t!(nav.fewer_subagents).to_owned(),
                false => t!(nav.more_finished, n = more),
            };
            let id = ("more-jobs", project.map_or(0, |id| id.0));
            let more = row(id, false).h(px(26.)).text_size(SMALL);
            div().child(more.child(muted().child(text)).on_click(cx.listener(
                move |this, _, _, cx| {
                    toggle(&mut this.past, project);
                    cx.notify();
                },
            )))
        });
        (rows, more)
    }

    fn externals(&self, model: &Model, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut runs: Vec<_> = model.externals.iter().collect();
        runs.sort_by_key(|run| Reverse(run.created_at()));
        let (mut done, mut rows) = (0, vec![]);
        for run in runs {
            let RunId::External(id) = run.id() else { continue };
            let active = model.on(View::External(id));
            let ended = run.closed_at().is_some();
            done += usize::from(ended);
            if ended && !self.outside && done > MAX_DONE && !active {
                continue;
            }
            let target = self.model.clone();
            let title = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
                .child(clean(run.title(), NAME_CHARS));
            let program = muted().max_w(px(90.)).truncate().text_size(SMALL).child(program(run));
            let row = row(("external", id), active)
                .on_click(move |_, _, cx| act(&target, cx, |m| m.open_external(id)))
                .child(dot(external::look(run).1))
                .child(title)
                .child(program);
            rows.push(row.into_any_element());
        }
        let (groups, old) = self.shown_groups(model);
        for group in groups {
            rows.extend(self.watched(group, model, cx));
        }
        let more = done.saturating_sub(MAX_DONE) + old.saturating_sub(MAX_DONE);
        if more > 0 {
            let text = match self.outside {
                true => t!(nav.fewer_subagents).to_owned(),
                false => t!(nav.more_finished, n = more),
            };
            let more = row("more-externals", false).h(px(26.)).text_size(SMALL);
            let more = more.child(muted().child(text)).on_click(cx.listener(|this, _, _, cx| {
                this.outside = !this.outside;
                cx.notify();
            }));
            rows.push(more.into_any_element());
        }
        rows
    }

    fn job(&self, wf: &Job, active: bool) -> Div {
        let (model, id) = (self.model.clone(), wf.id);
        let title = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(!active, |d| d.text_color(COLOR_TEXT_MUTED))
            .child(wf.spec.name.clone());
        let time = muted().flex_none().text_size(SMALL).font_features(even()).child(elapsed(wf));
        let line = div().flex().items_center().gap_2p5();
        div().child(
            row(("job", id.0), active)
                .h(px(48.))
                .flex_col()
                .items_stretch()
                .justify_center()
                .gap_1()
                .on_click(move |_, _, cx| act(&model, cx, |m| m.open_job(id)))
                .child(line.child(dot(job_color(wf))).child(title).child(time))
                .child(dots(wf).pl(px(17.)).overflow_hidden()),
        )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("jobs-scroll", window, cx);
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
        let externals = self.externals(model, cx);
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
        let (mut jobs, more) = self.jobs(None, model, cx);
        jobs.sort_by_key(|(at, _)| Reverse(*at));
        let jobs: Vec<_> = jobs.into_iter().map(|(_, row)| row).chain(more).collect();
        div()
            .key_context("Sidebar")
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
                        shortcut(&ShowHome, cx),
                        model.on(View::Home),
                        ShowHome,
                    ))
                    .child(place(
                        ("new", "plus"),
                        t!(nav.new_session),
                        shortcut(&NewSession, cx),
                        model.on(View::NewSession),
                        NewSession,
                    ))
                    .child(
                        place(
                            ("work", "work"),
                            t!(nav.work),
                            if pending > 0 { "".into() } else { shortcut(&ShowWork, cx) },
                            model.on(View::Work),
                            ShowWork,
                        )
                        .when(pending > 0, |d| {
                            d.child(
                                badge(pending.to_string(), COLOR_SEMANTIC_CHECKPOINT)
                                    .text_size(SMALL),
                            )
                        }),
                    )
                    .child(place(
                        ("files", "files"),
                        t!(nav.files),
                        shortcut(&ShowFiles, cx),
                        model.viewing,
                        ShowFiles,
                    )),
            )
            .child(
                div()
                    .id("jobs")
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&scroll)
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
                    .when(!jobs.is_empty(), |d| d.child(section(t!(nav.workflows)).children(jobs)))
                    .when(!externals.is_empty(), |d| {
                        d.child(section(t!(external.section)).children(externals))
                    }),
            )
            .child(div().flex_none().child(place(
                ("settings", "settings"),
                t!(nav.settings),
                shortcut(&ShowSettings, cx),
                model.on(View::Settings) || model.on(View::Stardome),
                ShowSettings,
            )))
            .children(self.menu.as_ref().map(|open| open.menu.clone()))
    }
}
