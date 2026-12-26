use gpui::{AnyElement, Context, Div, Entity, FontWeight, Task, Window, div, prelude::*, px};
use stardust_core::Backend;
use stardust_system::process::LINKS;
use stardust_texts::t;

use super::{OpenSignIn, accounts, act, menus, watch, widgets::*};
use crate::{
    client::Status,
    launch,
    model::{Changes, Model},
    review::{self, Level},
    settings::{Language, Settings},
    text::{explain, live},
    theme::*,
};

const WIDTH: f32 = 640.;

pub struct SettingsView {
    model: Entity<Model>,
    confirming: bool,
    leaving: Option<(Backend, bool)>,
    language: Language,
    off_path: bool,
    notifies: bool,
    findings: Findings,
    stardome: Option<Result<String, review::Trouble>>,
    asking: Option<Task<()>>,
}

#[derive(Clone, Copy)]
struct Findings {
    on: bool,
    from: Level,
    in_code: bool,
    in_tree: bool,
}

impl Findings {
    fn of(settings: &Settings) -> Self {
        Self {
            on: settings.findings,
            from: settings.findings_from,
            in_code: !settings.findings_off_code,
            in_tree: !settings.findings_off_tree,
        }
    }
}

fn line(icon: AnyElement, name: &str, detail: String) -> Div {
    div()
        .px_4()
        .py_3()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_none().w(px(20.)).flex().justify_center().child(icon))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::MEDIUM).child(name.to_owned()))
                .child(muted().text_size(SMALL).child(detail)),
        )
}

fn lines(all: Vec<Div>) -> Div {
    card().flex().flex_col().children(
        all.into_iter().enumerate().map(|(ix, line)| {
            line.when(ix > 0, |d| d.border_t_1().border_color(COLOR_BORDER_SUBTLE))
        }),
    )
}

impl SettingsView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::SESSIONS | Changes::STATUS | Changes::SYSTEM | Changes::JOBS;
        watch(&model, mask, cx);
        let settings = Settings::load();
        let findings = Findings::of(&settings);
        let Settings { language, notifications_off, .. } = settings;
        let notifies = !notifications_off;
        Self {
            model,
            confirming: false,
            leaving: None,
            language,
            off_path: false,
            notifies,
            findings,
            stardome: None,
            asking: None,
        }
    }

    pub fn enter(&mut self, cx: &mut Context<Self>) {
        self.confirming = false;
        self.leaving = self.leaving.filter(|(_, sent)| *sent);
        self.off_path = LINKS && !Settings::load().path_notice_closed && !launch::on_path();
        act(&self.model, cx, Model::read_backends);
        self.look_for_stardome(cx);
        cx.notify();
    }

    fn choose(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        language.apply();
        menus::set(cx);
        self.save(Settings { language, ..Settings::load() }, cx);
        cx.refresh_windows();
    }

    fn save(&self, settings: Settings, cx: &mut Context<Self>) {
        if let Err(e) = settings.save() {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
    }

    fn path_notice(&self, cx: &mut Context<Self>) -> Div {
        let icon = glyph("terminal", 18., COLOR_SEMANTIC_CHECKPOINT).into_any_element();
        card().child(
            line(icon, t!(settings.off_path), t!(settings.off_path_note).to_owned())
                .child(button("add-path", t!(settings.add_path), Look::Soft, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Err(e) = launch::add_to_path() {
                            act(&this.model, cx, |m| m.fail(e));
                        }
                        this.off_path = !launch::on_path();
                        cx.notify();
                    }),
                ))
                .child(
                    button("close-path", "", Look::Ghost, true)
                        .aria_label(t!(common.close))
                        .child(glyph("close", 14., COLOR_TEXT_MUTED))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.off_path = false;
                            this.save(
                                Settings { path_notice_closed: true, ..Settings::load() },
                                cx,
                            );
                            cx.notify();
                        })),
                ),
        )
    }

    fn languages(&self, cx: &mut Context<Self>) -> Div {
        let options = [
            (Language::System, t!(settings.automatic)),
            (Language::Es, "Español"),
            (Language::En, "English"),
        ];
        card().p_2().flex().gap_1().children(options.map(|(language, label)| {
            tab(("language", language as usize), label, self.language == language)
                .on_click(cx.listener(move |this, _, _, cx| this.choose(language, cx)))
        }))
    }

    fn notifications(&self, cx: &mut Context<Self>) -> Div {
        let options = [(true, t!(settings.notify_on)), (false, t!(settings.notify_off))];
        card().p_2().flex().gap_1().children(options.map(|(on, label)| {
            tab(("notify", on as usize), label, self.notifies == on).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.notifies = on;
                    this.save(Settings { notifications_off: !on, ..Settings::load() }, cx);
                    cx.notify();
                },
            ))
        }))
    }

    fn set(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        change(&mut settings);
        self.findings = Findings::of(&settings);
        self.save(settings, cx);
        cx.notify();
    }

    fn look_for_stardome(&mut self, cx: &mut Context<Self>) {
        let version = cx.background_spawn(async { review::version() });
        self.asking = Some(cx.spawn(async move |this, cx| {
            let version = version.await;
            let _ = this.update(cx, |this, cx| {
                (this.stardome, this.asking) = (Some(version), None);
                cx.notify();
            });
        }));
    }

    fn stardome(&self, cx: &mut Context<Self>) -> Div {
        let Findings { on, from, in_code, in_tree } = self.findings;
        let (color, detail) = match &self.stardome {
            None => (COLOR_TEXT_MUTED, t!(stardome.looking).to_owned()),
            Some(Ok(version)) => (COLOR_ACCENT_CERENKOV, t!(stardome.installed, version = version)),
            Some(Err(trouble)) => (COLOR_TEXT_MUTED, trouble.to_string()),
        };
        let icon = |name, color| glyph(name, 20., color).into_any_element();
        let title = line(icon("dome", color), "Stardome", detail);
        let title =
            title.child(self.switch("stardome", on, |settings, on| settings.findings = on, cx));
        let levels = [
            (Level::Low, t!(stardome.every)),
            (Level::Medium, t!(stardome.from_medium)),
            (Level::High, t!(stardome.only_high)),
        ];
        let levels = levels.map(|(level, label)| {
            tab(("level", level as usize), label, from == level).on_click(cx.listener(
                move |this, _, _, cx| this.set(|settings| settings.findings_from = level, cx),
            ))
        });
        let muted = |name| icon(name, COLOR_TEXT_MUTED);
        let level = line(
            muted("finding-medium"),
            t!(stardome.severity),
            t!(stardome.severity_note).to_owned(),
        );
        let code = line(muted("file"), t!(stardome.in_code), t!(stardome.in_code_note).to_owned());
        let tree =
            line(muted("folder"), t!(stardome.in_tree), t!(stardome.in_tree_note).to_owned());
        let more = [
            level.child(div().flex_none().flex().gap_1().children(levels)),
            code.child(self.switch("code", in_code, |s, on| s.findings_off_code = !on, cx)),
            tree.child(self.switch("tree", in_tree, |s, on| s.findings_off_tree = !on, cx)),
        ];
        lines(std::iter::once(title).chain(more.into_iter().filter(|_| on)).collect())
    }

    fn switch(
        &self,
        id: &'static str,
        now: bool,
        change: fn(&mut Settings, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        let options = [(true, t!(stardome.on)), (false, t!(stardome.off))];
        div().flex_none().flex().gap_1().children(options.map(|(on, label)| {
            tab((id, on as usize), label, now == on).on_click(
                cx.listener(move |this, _, _, cx| this.set(|settings| change(settings, on), cx)),
            )
        }))
    }

    fn account(&self, backend: Backend, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let known = model.online() && model.backends.is_some();
        let problem = model.problem(backend);
        let login = problem.as_ref().is_some_and(|p| p.needs_sign_in()) && known;
        let asking = self.leaving == Some((backend, false)) && known && problem.is_none();
        let detail = match &problem {
            _ if asking => t!(sign_in.confirm_logout, tool = backend.label()),
            _ if !known => t!(account.checking).to_owned(),
            None if accounts::tool(backend).is_none() => t!(account.ready_with_key).to_owned(),
            None => t!(account.ready).to_owned(),
            Some(_) if accounts::tool(backend).is_some() && login => t!(account.signed_out).into(),
            Some(problem) => explain(problem).replace('`', ""),
        };
        let icon = if known && problem.is_none() {
            logo(backend, 18.)
        } else {
            faded_logo(backend, 18.).into_any_element()
        };
        let base = line(icon, backend.label(), detail);
        let leaving = self.leaving.filter(|(b, _)| *b == backend).map(|(_, sent)| sent);
        let id = |name| (name, backend as usize);
        match accounts::tool(backend) {
            Some(_) if leaving == Some(true) => {
                base.child(button(id("leaving"), t!(sign_in.leaving), Look::Soft, false))
            }
            Some(_) if login => base.child(
                button(id("login"), t!(account.login), Look::Solid(COLOR_ACCENT_CERENKOV), true)
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(OpenSignIn(backend)), cx)
                    }),
            ),
            Some(_) if known && problem.is_none() && leaving.is_some() => base
                .child(button(id("stay"), t!(common.cancel), Look::Ghost, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.leaving = None;
                        cx.notify();
                    }),
                ))
                .child(
                    button(
                        id("leave"),
                        t!(account.logout),
                        Look::Solid(COLOR_SEMANTIC_FAULT),
                        true,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.leave(backend, cx))),
                ),
            Some(_) if known && problem.is_none() => {
                let free = self.leaving.is_none_or(|(_, sent)| !sent);
                base.child(button(id("logout"), t!(account.logout), Look::Soft, free).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if free {
                            this.leaving = Some((backend, false));
                            cx.notify();
                        }
                    }),
                ))
            }
            _ => base,
        }
    }

    fn leave(&mut self, backend: Backend, cx: &mut Context<Self>) {
        self.leaving = Some((backend, true));
        let this = cx.weak_entity();
        accounts::logout(&self.model, backend, cx, move |cx| {
            let _ = this.update(cx, |this, cx| {
                this.leaving = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    fn service(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let working = model.agents_working();
        let (color, detail) = match &model.status {
            Status::Online => (
                COLOR_SEMANTIC_VERIFIED,
                match working {
                    0 => t!(service.idle).to_owned(),
                    n => t!(service.busy, n = n),
                },
            ),
            Status::Connecting => (COLOR_SEMANTIC_CHECKPOINT, t!(service.connecting).to_owned()),
            Status::Outdated => (COLOR_SEMANTIC_CHECKPOINT, t!(service.outdated).to_owned()),
            Status::Offline(reason) => {
                (COLOR_SEMANTIC_FAULT, t!(service.offline_because, reason = reason))
            }
        };
        let can = matches!(model.status, Status::Online | Status::Outdated);
        let ask = working > 0 && model.online();
        let base = line(dot(color).into_any_element(), t!(service.name), detail);
        if self.confirming && ask {
            return base
                .child(button("keep", t!(common.cancel), Look::Ghost, true).flex_none().on_click(
                    cx.listener(|this, _, _, cx| {
                        this.confirming = false;
                        cx.notify();
                    }),
                ))
                .child(
                    button(
                        "restart",
                        t!(service.stop_and_restart),
                        Look::Solid(COLOR_SEMANTIC_FAULT),
                        true,
                    )
                    .flex_none()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirming = false;
                        act(&this.model, cx, Model::restart_service);
                    })),
                );
        }
        base.child(button("restart", t!(service.restart), Look::Soft, can).flex_none().on_click(
            cx.listener(move |this, _, _, cx| {
                if ask {
                    this.confirming = true;
                    cx.notify();
                } else {
                    act(&this.model, cx, Model::restart_service);
                }
            }),
        ))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accounts = Backend::ALL.map(|b| self.account(b, cx)).into();
        let service = self.service(cx);
        let languages = self.languages(cx);
        let notifications = self.notifications(cx);
        let stardome = self.stardome(cx);
        let path = self.off_path.then(|| self.path_notice(cx));
        let section = |name: &'static str, note: &'static str, body: Div| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(heading(name))
                .child(body)
                .child(muted().text_size(SMALL).child(note))
        };
        div().id("settings").size_full().overflow_y_scroll().child(
            div()
                .mx_auto()
                .w(px(WIDTH))
                .max_w_full()
                .px_4()
                .py_8()
                .flex()
                .flex_col()
                .gap_8()
                .child(
                    div()
                        .text_size(px(22.))
                        .line_height(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!(nav.settings)),
                )
                .children(path)
                .child(section(t!(settings.language), t!(settings.language_note), languages))
                .child(section(
                    t!(settings.notifications),
                    t!(settings.notifications_note),
                    notifications,
                ))
                .child(section(t!(stardome.title), t!(stardome.note), stardome))
                .child(section(t!(settings.accounts), t!(settings.accounts_note), lines(accounts)))
                .child(section(
                    t!(settings.service),
                    t!(settings.service_note),
                    lines(vec![service]),
                )),
        )
    }
}
