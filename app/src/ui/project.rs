use gpui::{
    ClickEvent, Context, Div, Entity, Focusable, FontWeight, Stateful, Window, div, prelude::*,
};
use stardust_core::{
    Backend, Engine, PermissionMode, Problem, Project, ProjectDefaults, ProjectId, Worktree,
    WorktreeId,
};
use stardust_texts::{permission_mode, t};

use super::{
    Confirm, NewSession, ShowFiles, accounts, act,
    clone_form::{CloneForm, column, field},
    folder_picker::FolderPicker,
    input::{Hint, TextInput},
    modes::{self, Question, Scope},
    session_start::{expand_home, repo_error},
    terminals::Terminals,
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Create, Model, Owner, TerminalId, View, no_sandbox},
    scale,
    talk::{Session, SessionStatus},
    text::{self, Live},
    theme::*,
};

pub struct ProjectView {
    model: Entity<Model>,
    terminals: Entity<Terminals>,
    from_github: bool,
    clone: Entity<CloneForm>,
    path: Entity<TextInput>,
    picker: Entity<FolderPicker>,
    name: Entity<TextInput>,
    editing: Option<Editing>,
    archived: bool,
    discarding: Option<WorktreeId>,
    error: Option<Live>,
}

struct Editing {
    project: ProjectId,
    name: Entity<TextInput>,
    setup: Entity<TextInput>,
    check: Entity<TextInput>,
    start: Entity<TextInput>,
    model: Entity<TextInput>,
    effort: Entity<TextInput>,
    backend: Option<Backend>,
    mode: Option<PermissionMode>,
    error: Option<Hint>,
}

impl ProjectView {
    pub fn new(model: Entity<Model>, terminals: Entity<Terminals>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::PROJECTS | Changes::SESSIONS | Changes::VIEW | Changes::STATUS;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if !changes.intersects(Changes::PROJECTS) {
                return;
            }
            let creating = model.read(cx).creating.clone();
            match creating {
                Create::Created => {
                    for input in [&this.path, &this.name] {
                        input.update(cx, |input, cx| input.set_text("", cx));
                    }
                    this.clone.update(cx, |clone, cx| clone.clear(cx));
                    act(&model, cx, |m| m.creating = Create::Idle);
                }
                Create::Failed(e) => {
                    if this.from_github {
                        this.clone.update(cx, |clone, _| clone.error = Some(e));
                    } else {
                        this.error = Some(e);
                    }
                    act(&model, cx, |m| m.creating = Create::Idle);
                }
                Create::Idle | Create::Sending => {}
            }
        })
        .detach();
        let path = cx.new(|cx| TextInput::new(|| t!(folder.example), 1, cx));
        Self {
            from_github: false,
            clone: cx.new(|cx| CloneForm::new(model.clone(), cx)),
            model,
            terminals,
            picker: cx.new(|cx| FolderPicker::new(Some(|| t!(project.folder)), path.clone(), cx)),
            path,
            name: cx.new(|cx| TextInput::new(|| t!(project.name_hint), 1, cx)),
            editing: None,
            archived: false,
            discarding: None,
            error: None,
        }
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let field = match self.from_github {
            true => self.clone.focus_handle(cx),
            false => self.path.focus_handle(cx),
        };
        window.focus(&field, cx);
        cx.notify();
    }

    fn choose(&mut self, from_github: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).creating != Create::Sending {
            self.from_github = from_github;
            self.focus(window, cx);
        }
    }

    fn sources(&self, cx: &mut Context<Self>) -> Div {
        let enabled = self.model.read(cx).creating != Create::Sending;
        let source = |id, icon, label: &'static str, from_github: bool| {
            let active = self.from_github == from_github;
            let color = if active { COLOR_TEXT_PRIMARY } else { COLOR_TEXT_MUTED };
            button(id, "", Look::Ghost, enabled || active)
                .aria_label(label)
                .flex_1()
                .when(active, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
                .child(glyph(icon, 15., color))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose(from_github, window, cx);
                }))
        };
        div()
            .w_full()
            .mb_2()
            .p_1()
            .flex()
            .gap_1()
            .rounded(px(RADIUS_NODE_CARD))
            .bg(veil(0.05))
            .child(source("from-folder", "folder", t!(project.from_folder), false))
            .child(source("from-github", "logo-github", t!(project.from_github), true))
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let (path, name) = (self.path.read(cx).text().trim(), self.name.read(cx).text().trim());
        let model = self.model.read(cx);
        if path.is_empty() || !model.online() || model.creating == Create::Sending {
            return;
        }
        let repo = expand_home(path);
        self.error = repo_error(&repo);
        if self.error.is_none() {
            let folder = repo.file_name().unwrap_or_default().to_string_lossy();
            let name = if name.is_empty() { folder.into_owned() } else { name.to_owned() };
            act(&self.model, cx, |m| m.create_project(name, repo));
        }
        cx.notify();
    }

    fn edit(&mut self, project: &Project, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |hint: Hint, text: &str| {
            let input = cx.new(|cx| TextInput::new(hint, 1, cx));
            input.update(cx, |input, cx| input.set_text(text.to_owned(), cx));
            input
        };
        let ProjectDefaults { setup, check, start, engine, .. } = &project.defaults;
        let model = engine.as_ref().and_then(|e| e.model.as_deref()).unwrap_or_default();
        let effort = engine.as_ref().and_then(|e| e.effort.as_deref()).unwrap_or_default();
        let start_hint: Hint = match cfg!(windows) {
            true => || t!(project.start_hint_windows),
            false => || t!(project.start_hint),
        };
        let editing = Editing {
            project: project.id,
            name: input(|| t!(project.name), &project.name),
            setup: input(|| t!(project.setup_hint), setup),
            check: input(|| t!(project.check_hint), check),
            start: input(start_hint, start),
            model: input(|| t!(project.model_hint), model),
            effort: input(|| t!(project.effort_hint), effort),
            backend: engine.as_ref().map(|e| e.backend),
            mode: project.defaults.permission_mode,
            error: None,
        };
        window.focus(&editing.name.focus_handle(cx), cx);
        self.editing = Some(editing);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else { return };
        let text = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let (id, name) = (editing.project, text(&editing.name));
        let model = text(&editing.model);
        let model = Some(model.as_str()).filter(|m| !m.is_empty());
        let effort = text(&editing.effort).to_lowercase();
        let effort = Some(effort.as_str()).filter(|e| !e.is_empty());
        let defaults = ProjectDefaults {
            setup: text(&editing.setup),
            check: text(&editing.check),
            start: text(&editing.start),
            engine: editing.backend.map(|b| Engine::new(b, model).with_effort(effort)),
            security: self.model.read(cx).project(id).and_then(|p| p.defaults.security),
            permission_mode: editing.mode,
        };
        if name.is_empty() {
            editing.error = Some(|| t!(project.needs_name));
        } else if !defaults.valid() {
            editing.error = Some(|| t!(project.bad_defaults));
        } else {
            self.editing = None;
            act(&self.model, cx, |m| m.update_project(id, name, defaults));
        }
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.model.read(cx).view == View::NewProject { self.create(cx) } else { self.save(cx) }
    }

    fn choose_mode(
        &mut self,
        mode: Option<PermissionMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editing) = &self.editing else { return };
        let system = self.model.read(cx).default_mode;
        let (wanted, now) = (mode.unwrap_or(system), editing.mode.unwrap_or(system));
        let (this, id) = (cx.weak_entity(), editing.project);
        let change = move |_: &mut Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |this, cx| {
                if let Some(editing) = this.editing.as_mut().filter(|e| e.project == id) {
                    editing.mode = mode;
                }
                cx.notify();
            });
        };
        let model = self.model.clone();
        modes::warner(&model, cx).update(cx, |warner, cx| {
            let question = Question::new(wanted, now, Some(Scope::Project));
            warner.ask(question, change, window, cx);
        });
    }

    fn modes(&self, editing: &Editing, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let (system, sandbox) = (model.default_mode, model.has_sandbox());
        let options = [None].into_iter().chain(PermissionMode::ALL.map(Some)).map(|mode| {
            let active = editing.mode == mode;
            let refused = mode
                .and_then(|mode| match editing.backend {
                    Some(backend) => model.refusal(backend, mode),
                    None => model.refusal(Backend::Claude, mode).filter(no_sandbox),
                })
                .map(|why| modes::refused(&why));
            let ready = refused.is_none();
            let label = mode.map_or_else(
                || modes::inherited(system, false),
                |mode| permission_mode(mode).to_owned(),
            );
            button(("mode", mode.map_or(0, |m| m as usize + 1)), "", Look::Ghost, ready)
                .aria_label(label.clone())
                .when(active, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
                .children(mode.map(|m| glyph(modes::icon(m), 15., modes::color(m))))
                .child(label)
                .when_some(refused, |b, why| {
                    b.tooltip(move |_, cx| tip_view(why.clone().into(), cx))
                })
                .when(ready, |b| {
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_mode(mode, window, cx);
                    }))
                })
        });
        let options = options.collect::<Vec<_>>();
        let about = editing.mode.map_or(t!(modes.project_note), modes::note);
        let why = editing.backend.and_then(|b| model.refusal(b, PermissionMode::Sandbox));
        let locked = why.and_then(|why| {
            let sign_in = accounts::sign_in(&why)?;
            let why = muted().text_size(SMALL).flex_1().min_w_0().child(modes::refused(&why));
            Some(div().flex().items_center().gap_2().child(why).child(sign_in))
        });
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(heading(t!(modes.title)))
            .child(div().flex().flex_wrap().gap_1().children(options))
            .child(muted().text_size(SMALL).child(about))
            .children(locked)
            .when(!sandbox, |d| {
                let why = modes::refused(&Problem::NoIsolation.into());
                d.child(
                    muted()
                        .text_size(SMALL)
                        .child(format!("{}: {why}", permission_mode(PermissionMode::Sandbox))),
                )
            })
    }

    fn preferences(&self, editing: &Editing, cx: &mut Context<Self>) -> Div {
        let agents = [None].into_iter().chain(Backend::ALL.map(Some)).map(|backend| {
            let active = editing.backend == backend;
            let label = backend.map_or(t!(project.last_used), Backend::label);
            button(label, "", Look::Ghost, true)
                .aria_label(label)
                .when(active, |b| b.bg(veil(0.11)).text_color(COLOR_TEXT_PRIMARY))
                .children(backend.map(|b| logo(b, 15.)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(editing) = &mut this.editing {
                        editing.backend = backend;
                    }
                    cx.notify();
                }))
        });
        let agents = agents.collect::<Vec<_>>();
        let note = |text: &'static str| muted().text_size(SMALL).child(text);
        let open = !self.model.read(cx).has_sandbox();
        card()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(field(t!(common.name), &editing.name))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(heading(t!(project.agent)))
                    .child(div().flex().flex_wrap().gap_1().children(agents))
                    .when(editing.backend.is_some(), |d| {
                        d.child(editing.model.clone()).child(editing.effort.clone())
                    }),
            )
            .child(self.modes(editing, cx))
            .child(field(t!(project.setup), &editing.setup).child(note(t!(project.setup_note))))
            .child(field(t!(project.check), &editing.check).child(note(t!(project.check_note))))
            .child(field(t!(project.start), &editing.start).child(note(t!(project.start_note))))
            .when(open, |d| d.child(note(t!(project.commands_open))))
            .children(editing.error.map(|e| fault(e())))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("cancel", t!(common.cancel), Look::Ghost, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.editing = None;
                            cx.notify();
                        }),
                    ))
                    .child(
                        button("save", t!(project.save), Look::Solid(COLOR_ACCENT_CERENKOV), true)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }

    fn worktree(&self, worktree: &Worktree, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let id = worktree.id;
        let (state, color) = worktree_look(worktree);
        let sessions = model.sessions.iter().filter(|s| s.worktree == id && !s.archived).count();
        let used = match (worktree.job, sessions) {
            (Some(job), _) => Some(job.to_string()),
            (None, 0) => None,
            (None, n) => Some(t!(common.sessions, n = n)),
        };
        let small = |text: String| muted().flex_none().text_size(SMALL).child(text);
        let enter = model.enters(worktree);
        let (retires, discards) = (model.retires(worktree), model.discards(worktree));
        let line = div()
            .h(px(44.))
            .px_3()
            .flex()
            .items_center()
            .gap_2p5()
            .child(glyph("branch", 15., COLOR_TEXT_MUTED))
            .child(div().flex_1().min_w_0().truncate().child(worktree.branch.clone()))
            .children(files(worktree.diff).map(small))
            .children(used.map(small))
            .child(badge(state, color).text_size(SMALL))
            .when(worktree.job.is_none(), |d| {
                d.child(
                    icon_button(
                        ("enter", id.0),
                        "plus",
                        t!(worktree.new_session),
                        Look::Ghost,
                        enter,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if enter {
                            act(&this.model, cx, |m| m.place = Some((id, None)));
                            window.dispatch_action(Box::new(NewSession), cx);
                        }
                    })),
                )
                .child(
                    button(("retire", id.0), t!(worktree.retire), Look::Ghost, retires)
                        .text_size(SMALL)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let model = this.model.read(cx);
                            if model.worktree(id).is_some_and(|w| model.retires(w)) {
                                let closing = model.terminals_in(id);
                                this.guard(closing, move |m| m.retire_worktree(id), cx);
                            }
                        })),
                )
                .child(
                    icon_button(
                        ("discard", id.0),
                        "trash",
                        t!(worktree.discard),
                        Look::Ghost,
                        discards,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if discards {
                            this.discarding = Some(id);
                            cx.notify();
                        }
                    })),
                )
            });
        let asking = (self.discarding == Some(id)).then(|| {
            let branch = &worktree.branch;
            warning(t!(worktree.discard_warning, branch = branch))
                .m_1()
                .child(button("keep", t!(common.keep), Look::Soft, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.discarding = None;
                        cx.notify();
                    },
                )))
                .child(
                    button(
                        "confirm",
                        t!(worktree.discard_confirm),
                        Look::Solid(COLOR_SEMANTIC_FAULT),
                        true,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.discarding = None;
                        let closing = this.model.read(cx).terminals_in(id);
                        this.guard(closing, move |m| m.discard_worktree(id), cx);
                        cx.notify();
                    })),
                )
        });
        div().child(line).children(asking)
    }

    fn guard(
        &self,
        closing: Vec<TerminalId>,
        run: impl FnOnce(&mut Model) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.terminals.update(cx, |all, cx| all.guard(closing, run, cx));
    }

    fn folder(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let sending = model.creating == Create::Sending;
        let ready = model.online() && !sending && !self.path.read(cx).text().trim().is_empty();
        let label = if sending { t!(project.creating) } else { t!(project.create) };
        column()
            .child(self.picker.clone())
            .child(field(t!(common.name), &self.name))
            .children(self.error.as_ref().map(|e| fault(&e.to_string())))
            .child(
                div().flex().justify_end().child(
                    button("create", label, Look::Solid(COLOR_ACCENT_CERENKOV), ready)
                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                ),
            )
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let fields = match self.from_github {
            true => self.clone.clone().into_any_element(),
            false => self.folder(cx).into_any_element(),
        };
        div()
            .min_h_full()
            .p_6()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(glyph("folder", 34., COLOR_ACCENT_CERENKOV))
            .child(
                div()
                    .mt_3()
                    .mb_6()
                    .text_size(px(22.))
                    .line_height(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!(nav.new_project)),
            )
            .child(column().max_w(px(440.)).min_h(px(330.)).child(self.sources(cx)).child(fields))
    }

    fn page(&self, project: &Project, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let online = model.online();
        let listed = |s| session_row(&self.model, model, s);
        let sessions: Vec<_> = model.sessions_of(Some(project.id)).map(listed).collect();
        let archived: Vec<_> = model.archived_of(Some(project.id)).map(listed).collect();
        let worktrees: Vec<_> =
            model.worktrees_of(&project.repo).filter(|w| !w.in_place).cloned().collect();
        let worktrees: Vec<_> = worktrees.iter().map(|w| self.worktree(w, cx)).collect();
        let editing = self.editing.as_ref().filter(|e| e.project == project.id);
        let preferences = editing.map(|editing| self.preferences(editing, cx));
        let name = div()
            .truncate()
            .text_size(px(22.))
            .line_height(px(30.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(project.name.clone());
        let (edited, id) = (project.clone(), project.id);
        let header =
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(sign("folder", COLOR_ACCENT_CERENKOV))
                .child(
                    div().flex_1().min_w_0().child(name).child(
                        muted().truncate().text_size(SMALL).child(short_path(&project.repo)),
                    ),
                )
                .child(
                    button("files", t!(nav.files), Look::Ghost, true)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowFiles), cx)),
                )
                .child(button("edit", t!(project.preferences), Look::Ghost, online).on_click(
                    cx.listener(move |this, _, window, cx| {
                        if online {
                            this.edit(&edited, window, cx)
                        }
                    }),
                ))
                .child(button("remove", t!(project.remove), Look::Ghost, online).on_click(
                    cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        if online && ev.click_count() == 1 {
                            let place = this.model.read(cx).terminals_at(Owner::Project(id));
                            let closing = place.map(|terminal| terminal.id).collect();
                            this.guard(closing, move |m| m.remove_project(id), cx);
                        }
                    }),
                ))
                .child(
                    button("start", "", Look::Solid(COLOR_ACCENT_CERENKOV), true)
                        .aria_label(t!(nav.new_session))
                        .child(glyph("plus", 15., COLOR_TEXT_ON_ACCENT))
                        .child(t!(nav.new_session))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx)),
                );
        let empty = sessions.is_empty();
        let section = |name: &'static str| div().flex().flex_col().gap_2().child(heading(name));
        let hidden = archived.len();
        div()
            .mx_auto()
            .w_full()
            .max_w(px(900.))
            .px_6()
            .py_6()
            .flex()
            .flex_col()
            .gap_8()
            .child(header)
            .children(preferences)
            .child(
                section(t!(nav.sessions))
                    .when(empty, |d| {
                        d.child(
                            card()
                                .p_6()
                                .flex()
                                .justify_center()
                                .child(muted().child(t!(project.no_sessions))),
                        )
                    })
                    .when(!empty, |d| d.child(card().p_1().children(sessions))),
            )
            .when(!worktrees.is_empty(), |d| {
                d.child(section(t!(project.worktrees)).child(card().p_1().children(worktrees)))
            })
            .when(hidden > 0, |d| {
                let icon = if self.archived { "chevron-up" } else { "chevron" };
                let toggle =
                    button("archived", t!(project.archived, n = hidden), Look::Ghost, true)
                        .self_start()
                        .child(glyph(icon, 13., COLOR_TEXT_MUTED))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.archived = !this.archived;
                            cx.notify();
                        }));
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(toggle)
                        .when(self.archived, |d| d.child(card().p_1().children(archived))),
                )
            })
    }
}

impl Render for ProjectView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("project-scroll", window, cx);
        let model = self.model.read(cx);
        let project = match model.view {
            View::Project(id) => model.project(id).cloned(),
            _ => None,
        };
        let content = match project {
            Some(project) => self.page(&project, cx),
            None => self.form(cx),
        };
        div()
            .id("project")
            .key_context("Menu")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .size_full()
            .track_scroll(&scroll)
            .overflow_y_scroll()
            .child(content)
    }
}

pub fn session_row(target: &Entity<Model>, model: &Model, session: &Session) -> Stateful<Div> {
    let (target, id) = (target.clone(), session.id);
    let (state, color) = look(model, session);
    let worktree = model.worktree(session.worktree);
    let changes = worktree.and_then(|w| files(w.diff));
    let quiet = session.archived || session.status == SessionStatus::Done;
    row(("project-session", id.0), false)
        .h(px(44.))
        .px_3()
        .on_click(move |_, _, cx| act(&target, cx, |m| m.open_session(id)))
        .child(logo(session.engine.backend, 16.))
        .child(div().flex_1().min_w_0().truncate().child(session.title.clone()))
        .child(
            muted()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .text_size(SMALL)
                .child(glyph("branch", 13., COLOR_TEXT_MUTED))
                .children(worktree.map(|w| w.base_branch.clone())),
        )
        .children(model.held(id).and_then(|held| modes::sign(("mode-sign", id.0), held.mode)))
        .children(changes.map(|c| muted().flex_none().text_size(SMALL).child(c)))
        .when(!quiet, |d| d.child(badge(state, color).text_size(SMALL)))
        .child(muted().flex_none().text_size(SMALL).child(text::ago(session.created_at)))
}
