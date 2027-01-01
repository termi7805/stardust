use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, ScrollAnchor, SharedString, Stateful,
    Window, div, prelude::*,
};
use stardust_core::{Backend, PermissionMode};
use stardust_system::process::LINKS;
use stardust_texts::t;

use super::{
    Confirm, Dismiss, LargerText, OpenInEditor, OpenSignIn, SmallerText, UsualText, accounts, act,
    desk,
    input::{TextInput, Typed},
    menus,
    modes::{self, Question, Scope},
    shortcuts::shortcut,
    stardome::StardomeView,
    watch,
    widgets::*,
};
use crate::{
    client::Status,
    launch,
    model::{Changes, Model, View},
    scale::{self, Part, Sizes, Step, Unit},
    settings::{Language, Settings},
    text::{explain, live},
    theme::*,
};

mod editors;
mod watching;

use editors::EditorsState;
use watching::WatchingState;

pub const WIDTH: f32 = 640.;

pub struct SettingsView {
    model: Entity<Model>,
    confirming: bool,
    leaving: Option<(Backend, bool)>,
    language: Language,
    off_path: bool,
    notifies: bool,
    pairs: bool,
    stardome: Entity<StardomeView>,
    sizes: [Entity<TextInput>; 2],
    wrong: Option<Part>,
    watching: WatchingState,
    editors: EditorsState,
}

pub fn line(icon: AnyElement, name: &str, detail: String) -> Div {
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

pub fn lines(all: Vec<Div>) -> Div {
    card().flex().flex_col().children(
        all.into_iter().enumerate().map(|(ix, line)| {
            line.when(ix > 0, |d| d.border_t_1().border_color(COLOR_BORDER_SUBTLE))
        }),
    )
}

pub fn section(name: &'static str, note: impl Into<SharedString>, body: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(heading(name))
        .child(body)
        .child(muted().text_size(SMALL).child(note.into()))
}

impl SettingsView {
    pub fn new(
        model: Entity<Model>,
        stardome: Entity<StardomeView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&stardome, |_, _, cx| cx.notify()).detach();
        let mask = Changes::PROJECTS
            | Changes::SESSIONS
            | Changes::STATUS
            | Changes::SYSTEM
            | Changes::JOBS;
        watch(&model, mask, cx);
        let Settings { language, notifications_off, pairs_off, .. } = Settings::load();
        let notifies = !notifications_off;
        let sizes = Part::ALL.map(|part| Self::size_field(part, window, cx));
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.watching.look_again();
                if this.model.read(cx).view == View::Settings {
                    this.look_for_editors(cx);
                }
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<Sizes>(|this, cx| this.show_sizes(cx)).detach();
        let this = Self {
            model,
            confirming: false,
            leaving: None,
            language,
            off_path: false,
            notifies,
            pairs: !pairs_off,
            stardome,
            sizes,
            wrong: None,
            watching: WatchingState::read(),
            editors: EditorsState::new(cx),
        };
        this.write_sizes(cx);
        this
    }

    fn size_field(part: Part, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(|| "", 1, cx).bare());
        let focus = input.focus_handle(cx);
        cx.subscribe(&input, |this, _, _: &Typed, cx| {
            this.wrong = None;
            cx.notify();
        })
        .detach();
        let field = input.clone();
        cx.on_focus(&focus, window, move |_, _, cx| {
            field.update(cx, |input, cx| input.select(0..input.text().len(), cx));
        })
        .detach();
        cx.on_blur(&focus, window, move |this, window, cx| {
            if window.is_window_active() {
                this.read_size(part, cx);
                this.write_sizes(cx);
            }
        })
        .detach();
        input
    }

    fn write_sizes(&self, cx: &mut Context<Self>) {
        let sizes = scale::sizes(cx);
        for part in Part::ALL {
            let text = sizes.of(part).to_string();
            self.sizes[part as usize].update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    fn show_sizes(&mut self, cx: &mut Context<Self>) {
        self.wrong = None;
        self.write_sizes(cx);
        cx.notify();
    }

    fn read_size(&mut self, part: Part, cx: &mut Context<Self>) {
        let sizes = scale::sizes(cx).written(part, self.sizes[part as usize].read(cx).text());
        match sizes {
            Some(sizes) => self.resize(sizes, cx),
            None => {
                self.wrong = Some(part);
                cx.notify();
            }
        }
    }

    fn resize(&mut self, sizes: Sizes, cx: &mut Context<Self>) {
        self.wrong = None;
        cx.notify();
        if let Err(e) = scale::set(sizes, cx) {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
    }

    pub fn enter(&mut self, cx: &mut Context<Self>) {
        self.confirming = false;
        self.watching = WatchingState::read();
        self.read_editors(cx);
        self.show_sizes(cx);
        self.leaving = self.leaving.filter(|(_, sent)| *sent);
        self.off_path = LINKS && !Settings::load().path_notice_closed && !launch::on_path();
        act(&self.model, cx, Model::read_backends);
        self.stardome.update(cx, |stardome, cx| stardome.look(cx));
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

    fn size(&self, part: Part, cx: &mut Context<Self>) -> Div {
        let sizes = scale::sizes(cx);
        let (icon, name, detail) = match part {
            Part::Interface => {
                ("text", t!(settings.interface_size), t!(settings.interface_size_note))
            }
            Part::Code => ("code", t!(settings.code_size), t!(settings.code_size_note)),
        };
        let id = |name| (name, part as usize);
        let can = |step| sizes.can(part, step);
        let by = |button: Stateful<Div>, step| {
            button.flex_none().when(can(step), |button| {
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.resize(scale::sizes(cx).after(&[part], step), cx);
                }))
            })
        };
        let (smaller, larger) = (t!(settings.smaller), t!(settings.larger));
        let usual = can(Step::Usual)
            .then(|| by(button(id("usual"), t!(settings.usual), Look::Ghost, true), Step::Usual));
        let less = icon_button(id("less"), "minus", smaller, Look::Soft, can(Step::Smaller));
        let more = icon_button(id("more"), "plus", larger, Look::Soft, can(Step::Larger));
        let line = line(glyph(icon, 18., COLOR_TEXT_MUTED).into_any_element(), name, detail.into())
            .children(usual)
            .child(by(less, Step::Smaller))
            .child(self.size_box(part, name, sizes.unit, cx))
            .child(by(more, Step::Larger));
        let wrong = (self.wrong == Some(part)).then(|| {
            let (least, most) = sizes.ends(part);
            let text = t!(settings.size_ends, least = least, most = most, unit = sizes.unit.sign());
            div().px_4().pb_3().flex().justify_end().text_size(SMALL).child(text)
        });
        div().child(line).children(wrong.map(|note| note.text_color(COLOR_SEMANTIC_FAULT)))
    }

    fn size_box(
        &self,
        part: Part,
        name: &'static str,
        unit: Unit,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let input = &self.sizes[part as usize];
        let read = scale::sizes(cx).written(part, input.read(cx).text());
        let border = match self.wrong == Some(part) && read.is_none() {
            true => COLOR_SEMANTIC_FAULT,
            false => COLOR_BORDER_STRONG,
        };
        div()
            .id(("size", part as usize))
            .aria_label(name)
            .key_context("Menu")
            .on_action(cx.listener(move |this, _: &Confirm, _, cx| this.read_size(part, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.show_sizes(cx)))
            .flex_none()
            .w(px(76.))
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .border_1()
            .border_color(border)
            .bg(COLOR_SURFACE_VOID)
            .child(div().flex_1().min_w_0().child(input.clone()))
            .child(muted().flex_none().child(unit.sign()))
    }

    fn text_sizes(&self, cx: &mut Context<Self>) -> Div {
        let sizes = scale::sizes(cx);
        let options =
            [(Unit::Percent, t!(settings.in_percent)), (Unit::Pixels, t!(settings.in_pixels))];
        let units = div().p_2().flex().gap_1().children(options.map(|(unit, label)| {
            tab(("unit", unit as usize), label, sizes.unit == unit).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.resize(scale::sizes(cx).in_unit(unit), cx);
                },
            ))
        }));
        let parts = Part::ALL.map(|part| self.size(part, cx));
        lines([units].into_iter().chain(parts).collect())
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

    fn pairs(&self, cx: &mut Context<Self>) -> Div {
        let options = [(true, t!(settings.pairs_on)), (false, t!(settings.pairs_off))];
        card().p_2().flex().gap_1().children(options.map(|(on, label)| {
            tab(("pairs", on as usize), label, self.pairs == on).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.pairs = on;
                    this.save(Settings { pairs_off: !on, ..Settings::load() }, cx);
                    let views: Vec<_> = desk::views(cx).cloned().collect();
                    for files in views {
                        files.update(cx, |files, cx| files.close_pairs(on, cx));
                    }
                    cx.notify();
                },
            ))
        }))
    }

    fn account(&self, backend: Backend, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let known = model.online() && model.backends.is_some();
        let problem = model.problem(backend);
        let login = problem.as_ref().is_some_and(|p| p.needs_sign_in()) && known;
        let asking = self.leaving == Some((backend, false)) && known && problem.is_none();
        let shared = known && problem.is_none() && model.shares_session(backend);
        let another = accounts::has_another_session(backend);
        let detail = match &problem {
            _ if asking && another => {
                t!(sign_in.confirm_logout_own, tool = backend.label())
            }
            _ if asking => t!(sign_in.confirm_logout, tool = backend.label()),
            _ if !known => t!(account.checking).to_owned(),
            None if accounts::tool(backend).is_none() => t!(account.ready_with_key).to_owned(),
            None if shared => t!(account.ready_shared, tool = backend.label()),
            None if another => t!(account.ready_own).to_owned(),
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
            Some(_) if login || shared => base.child(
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

    fn choose_mode(&mut self, mode: PermissionMode, window: &mut Window, cx: &mut Context<Self>) {
        let (model, now) = (self.model.clone(), self.model.read(cx).default_mode);
        if mode == now {
            return;
        }
        let target = model.clone();
        modes::warner(&model, cx).update(cx, |warner, cx| {
            let question = Question::new(mode, now, Some(Scope::Everywhere));
            let change = move |_: &mut Window, cx: &mut gpui::App| {
                act(&target, cx, |m| m.set_default_mode(mode));
            };
            warner.ask(question, change, window, cx);
        });
    }

    fn modes(&self, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let (now, online) = (model.default_mode, model.online());
        let tiles = PermissionMode::ALL.map(|mode| {
            let refusals = Backend::ALL.map(|backend| model.refusal(backend, mode));
            let why =
                refusals.iter().flatten().next().filter(|_| refusals.iter().all(Option::is_some));
            let ready = online && why.is_none();
            modes::tile(mode, now == mode, ready, why).when(ready, |tile| {
                tile.on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_mode(mode, window, cx);
                }))
            })
        });
        let agents = Backend::ALL.map(|backend| {
            let offered = modes::offered(model, backend);
            let detail = match modes::missing(model, backend) {
                Some(why) => format!("{offered}. {why}"),
                None => offered,
            };
            line(logo(backend, 18.), backend.label(), detail)
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().flex().flex_wrap().gap_2().children(tiles))
            .child(muted().text_size(SMALL).child(t!(modes.offers)))
            .child(lines(agents.into()))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("settings-scroll", window, cx);
        let accounts = Backend::ALL.map(|b| self.account(b, cx)).into();
        let service = self.service(cx);
        let modes = self.modes(cx);
        let languages = self.languages(cx);
        let sizes = self.text_sizes(cx);
        let mut sizes_note = t!(
            settings.sizes_note,
            larger = shortcut(&LargerText, cx),
            smaller = shortcut(&SmallerText, cx),
            usual = shortcut(&UsualText, cx)
        );
        if scale::sizes(cx).unit == Unit::Pixels {
            sizes_note = format!("{sizes_note} {}", t!(settings.pixels_note));
        }
        let notifications = self.notifications(cx);
        let watching = self.watching(cx);
        let pairs = self.pairs(cx);
        let editors = self.editors(cx);
        let editors_note = t!(editor.note, keys = shortcut(&OpenInEditor, cx));
        let anchor = ScrollAnchor::for_handle(scroll.clone());
        self.seek_editors(&anchor, window, cx);
        let stardome = self.stardome.update(cx, |stardome, cx| stardome.card(cx));
        let path = self.off_path.then(|| self.path_notice(cx));
        div().id("settings").size_full().track_scroll(&scroll).overflow_y_scroll().child(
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
                .child(section(t!(settings.sizes), sizes_note, sizes))
                .child(section(
                    t!(settings.notifications),
                    t!(settings.notifications_note),
                    notifications,
                ))
                .child(section(t!(watching.title), t!(watching.note), watching))
                .child(section(t!(settings.pairs), t!(settings.pairs_note), pairs))
                .child(
                    section(t!(editor.title), editors_note, editors)
                        .id("editors")
                        .anchor_scroll(Some(anchor)),
                )
                .child(section(t!(stardome.title), t!(stardome.note), stardome))
                .child(section(t!(settings.accounts), t!(settings.accounts_note), lines(accounts)))
                .child(section(t!(modes.title), t!(modes.note), modes))
                .child(section(
                    t!(settings.service),
                    t!(settings.service_note),
                    lines(vec![service]),
                )),
        )
    }
}
