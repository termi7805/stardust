use std::path::PathBuf;

use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, Pixels, Point, Rgba, SharedString,
    Stateful, Subscription, Task, Window, div, prelude::*,
};
use stardust_texts::t;

use self::{
    approval::{Approval, Ended},
    module::{GitForm, ModuleForm},
    rule::{Edited, RuleForm},
};
use super::{
    context_menu::{Choice, Closed, ContextMenu},
    input::TextInput,
    settings::{line, lines},
    widgets::*,
};
use crate::{
    own::{self, Module, Net, Offer, Own, Rule, Standing, State, When, joined},
    review::MAX_TEXT,
    rules::Snag,
    text::{clean, reveal},
    theme::*,
};

mod approval;
mod module;
mod rule;

const LABEL: f32 = 120.;
const LONGEST: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    New,
    Rule(String),
    Module(String, bool),
}

enum Page {
    Look,
    Rule(Entity<RuleForm>, #[expect(dead_code)] Subscription),
    Module(Entity<ModuleForm>),
    Git(Entity<GitForm>),
    Approval(Entity<Approval>, #[expect(dead_code)] Subscription),
}

struct Open {
    key: Key,
    page: Page,
    removing: bool,
}

struct Head {
    id: (&'static str, usize),
    icon: &'static str,
    color: Rgba,
    name: String,
    badges: Vec<Div>,
    detail: String,
    end: Option<Stateful<Div>>,
}

pub struct Saved;

pub struct OwnView {
    project: Option<(PathBuf, String)>,
    own: Option<Result<Own, Snag>>,
    reading: Option<Task<()>>,
    doing: Option<Task<()>>,
    open: Option<Open>,
    refused: Option<Snag>,
    menu: Option<(Entity<ContextMenu>, Subscription)>,
}

impl EventEmitter<Saved> for OwnView {}

fn field(label: &'static str) -> Div {
    let name = div().flex_none().w(px(LABEL)).pt(px(8.)).text_color(COLOR_TEXT_MUTED);
    div().flex().items_start().gap_3().child(name.child(label))
}

fn named(label: &'static str, input: &Entity<TextInput>) -> Div {
    field(label).child(div().flex_1().min_w_0().child(input.clone()))
}

fn safe(text: &str) -> String {
    clean(&reveal(text), MAX_TEXT)
}

fn part(icon: &'static str, title: &'static str, exact: String, note: &'static str) -> Div {
    let icon = div().flex_none().pt(px(2.)).child(glyph(icon, 16., COLOR_TEXT_MUTED));
    let exact = (!exact.is_empty()).then(|| div().font_family(mono()).child(exact));
    div().flex().gap_3().child(icon).child(
        div().flex_1().min_w_0().child(div().font_weight(FontWeight::MEDIUM).child(title)).child(
            div()
                .text_size(SMALL)
                .children(exact)
                .children((!note.is_empty()).then(|| muted().child(note))),
        ),
    )
}

fn reach(places: &[String], network: bool, sites: Option<&[String]>) -> [Div; 2] {
    let reads = match places {
        [] => t!(own.reads_all),
        _ => t!(own.reads_some),
    };
    let (shown, note) = match sites {
        Some(sites) => (safe(&sites.join(", ")), t!(own.reaches_some)),
        None if network => (String::new(), t!(own.reaches_all)),
        None => (String::new(), t!(own.reaches_none)),
    };
    [
        part("file", t!(own.reads), safe(&places.join(", ")), reads),
        part("globe", t!(own.reaches), shown, note),
    ]
}

fn detail(rule: &Rule) -> String {
    let what = clean(&reveal(rule.what()), LONGEST);
    let text = match rule.when {
        When::Added => t!(own.if_added, what = what),
        When::Removed => t!(own.if_removed, what = what),
        When::Missing => t!(own.if_missing, what = what),
    };
    let places = clean(&reveal(&rule.places.join(", ")), LONGEST);
    let text = if places.is_empty() { text } else { t!(own.inside, text = text, places = places) };
    match &rule.trial.state[..] {
        "wrong" => t!(own.wrong_example, text = text),
        _ => text,
    }
}

fn to_base(base: Option<&str>) -> SharedString {
    match base {
        Some(base) => t!(own.to_base, base = base).into(),
        None => t!(own.to_commit).into(),
    }
}

impl OwnView {
    pub fn new() -> Self {
        Self {
            project: None,
            own: None,
            reading: None,
            doing: None,
            open: None,
            refused: None,
            menu: None,
        }
    }

    pub fn enter(&mut self, project: Option<(PathBuf, String)>, cx: &mut Context<Self>) {
        if self.project != project {
            (self.own, self.project) = (None, project);
        }
        (self.open, self.refused, self.doing, self.menu) = (None, None, None, None);
        self.read(cx);
    }

    pub fn read(&mut self, cx: &mut Context<Self>) {
        let Some((folder, _)) = self.project.clone() else {
            (self.own, self.reading) = (None, None);
            return;
        };
        let own = cx.background_spawn(async move { Own::read(&folder) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let own = own.await;
            let _ = this.update(cx, |this, cx| {
                (this.own, this.reading) = (Some(own), None);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn own(&self) -> Option<&Own> {
        self.own.as_ref()?.as_ref().ok()
    }

    fn act(
        &mut self,
        what: impl FnOnce(&PathBuf, &str) -> Result<(), Snag> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (Some((folder, _)), Some(stamp)) =
            (self.project.clone(), self.own().map(|own| own.stamp.clone()))
        else {
            return;
        };
        if self.doing.is_some() || self.reading.is_some() {
            return;
        }
        self.refused = None;
        let done = cx.background_spawn(async move {
            let done = what(&folder, &stamp);
            let own = Own::read(&folder);
            let moved = own.as_ref().is_ok_and(|own| own.stamp != stamp);
            let done = match done {
                Err(Snag::Refused(_)) if moved => Err(Snag::Refused(t!(own.moved).into())),
                done => done,
            };
            (done, own)
        });
        self.doing = Some(cx.spawn(async move |this, cx| {
            let (done, own) = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.own, this.doing) = (Some(own), None);
                match done {
                    Ok(()) => {
                        this.open = None;
                        cx.emit(Saved);
                    }
                    Err(snag) => this.refused = Some(snag),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show(&mut self, key: Key, page: Page, cx: &mut Context<Self>) {
        self.refused = None;
        self.open = Some(Open { key, page, removing: false });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        (self.open, self.refused) = (None, None);
        cx.notify();
    }

    fn is_open(&self, key: &Key) -> bool {
        self.open.as_ref().is_some_and(|open| open.key == *key)
    }

    fn edit_rule(&mut self, key: Key, rule: Rule, window: &mut Window, cx: &mut Context<Self>) {
        let Some((folder, _)) = self.project.clone() else { return };
        let form = cx.new(|cx| RuleForm::new(folder, rule, window, cx));
        let edited = cx.subscribe(&form, |_, _, _: &Edited, cx| cx.notify());
        self.show(key, Page::Rule(form, edited), cx);
    }

    fn edit_module(
        &mut self,
        key: Key,
        module: Option<&Module>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = module.and_then(Module::draft);
        let form = cx.new(|cx| ModuleForm::new(draft, window, cx));
        cx.observe(&form, |_, _, cx| cx.notify()).detach();
        self.show(key, Page::Module(form), cx);
    }

    fn open_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| GitForm::new(window, cx));
        cx.observe(&form, |_, _, cx| cx.notify()).detach();
        self.show(Key::New, Page::Git(form), cx);
    }

    fn review(&mut self, key: Key, name: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        if self.doing.is_some() {
            return;
        }
        (self.refused, self.open) = (None, None);
        let folder = project.0.clone();
        let offer = cx.background_spawn(async move { Offer::read(&folder, &name) });
        self.doing = Some(cx.spawn(async move |this, cx| {
            let offer = offer.await;
            let _ = this.update(cx, |this, cx| {
                this.doing = None;
                match offer {
                    Ok(offer) => {
                        let base = this.own().and_then(|own| own.base.clone());
                        let approval = cx.new(|_| Approval::new(project, base, offer));
                        let ended = cx.subscribe(&approval, Self::ended);
                        this.show(key, Page::Approval(approval, ended), cx);
                    }
                    Err(snag) => {
                        this.refused = Some(snag);
                        this.read(cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn ended(&mut self, _: Entity<Approval>, ended: &Ended, cx: &mut Context<Self>) {
        match ended {
            Ended::Closed => self.close(cx),
            Ended::Approved => {
                self.close(cx);
                self.read(cx);
                cx.emit(Saved);
            }
            Ended::Failed => self.read(cx),
        }
    }

    fn add(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let choice = |icon, label, open: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let view = view.clone();
            Choice::new(icon, label, move |window, cx| {
                view.update(cx, |this, cx| open(this, window, cx));
            })
        };
        let groups = vec![vec![
            choice("search", t!(own.new_rule), |this, window, cx| {
                this.edit_rule(Key::New, Rule::default(), window, cx);
            }),
            choice("code", t!(own.new_module), |this, window, cx| {
                this.edit_module(Key::New, None, window, cx);
            }),
            choice("branch", t!(own.new_from_git), Self::open_git),
        ]];
        let menu = ContextMenu::open(at, groups, window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &Closed, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    fn add_button(&self, can: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        button("add-own", "", Look::Soft, can)
            .aria_label(t!(own.add))
            .child(glyph("plus", 14., COLOR_TEXT_PRIMARY))
            .child(t!(own.add))
            .child(glyph("chevron", 14., COLOR_TEXT_MUTED))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if can {
                    this.add(ev.position(), window, cx);
                }
            }))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(Open { key, page, .. }) = &self.open else { return };
        let old = match key {
            Key::New => None,
            Key::Rule(name) | Key::Module(name, _) => Some(name.clone()),
        };
        match page {
            Page::Rule(form, _) => {
                let rule = form.update(cx, |form, cx| form.written(cx));
                self.act(
                    move |folder, stamp| own::save_rule(folder, stamp, old.as_deref(), &rule),
                    cx,
                );
            }
            Page::Module(form) => {
                let draft = form.update(cx, |form, cx| form.written(cx));
                self.act(
                    move |folder, stamp| own::save_module(folder, stamp, old.as_deref(), &draft),
                    cx,
                );
            }
            Page::Git(form) => {
                let (from, commit) = form.update(cx, |form, cx| form.written(cx));
                self.act(move |folder, _| own::bring(folder, Some((&from, &commit))), cx);
            }
            Page::Look | Page::Approval(..) => {}
        }
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        match self.open.as_ref().map(|open| open.key.clone()) {
            Some(Key::Rule(id)) => {
                self.act(move |folder, stamp| own::remove_rule(folder, stamp, &id), cx);
            }
            Some(Key::Module(name, _)) => {
                self.act(move |folder, stamp| own::remove_module(folder, stamp, &name), cx);
            }
            Some(Key::New) | None => {}
        }
    }

    fn press(
        &self,
        id: &'static str,
        label: &'static str,
        look: Look,
        press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let can = self.doing.is_none();
        button(id, label, look, can).on_click(cx.listener(move |this, _, window, cx| {
            if can {
                press(this, window, cx);
            }
        }))
    }

    fn cancel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        self.press("cancel-own", t!(common.cancel), Look::Ghost, |this, _, cx| this.close(cx), cx)
    }

    fn removal(&self, cx: &mut Context<Self>) -> Div {
        let red = Look::Solid(COLOR_SEMANTIC_FAULT);
        let keep = |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            if let Some(open) = &mut this.open {
                open.removing = false;
            }
            cx.notify();
        };
        let ask = div().flex_1().min_w(px(180.)).text_size(SMALL).child(t!(own.ask_remove));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(ask)
            .child(self.press("keep-own", t!(common.cancel), Look::Ghost, keep, cx))
            .child(self.press(
                "drop-own",
                t!(stardome.remove),
                red,
                |this, _, cx| this.remove(cx),
                cx,
            ))
    }

    fn ask_removal(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let ask = |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            if let Some(open) = &mut this.open {
                open.removing = true;
            }
            cx.notify();
        };
        self.press("remove-own", t!(stardome.remove), Look::Ghost, ask, cx)
    }

    fn feet(
        &self,
        open: &Open,
        (label, ready): (&'static str, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        if open.removing {
            return self.removal(cx);
        }
        let can = ready && self.doing.is_none();
        let accent = Look::Solid(COLOR_ACCENT_CERENKOV);
        let label = if self.doing.is_some() { t!(own.saving) } else { label };
        let save =
            button("save-own", label, accent, can).on_click(cx.listener(move |this, _, _, cx| {
                if can {
                    this.save(cx);
                }
            }));
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(open.key != Key::New, |d| d.child(self.ask_removal(cx)))
            .child(div().flex_1())
            .child(self.cancel(cx))
            .child(save)
    }

    fn page(&self, open: &Open, own: &Own, cx: &mut Context<Self>) -> Div {
        let body = div().px_4().pb_4().flex().flex_col().gap_4();
        let body = body.children(self.refused.as_ref().map(|snag| fault(&snag.to_string())));
        match &open.page {
            Page::Rule(form, _) => {
                let ready = form.update(cx, |form, cx| form.is_ready(cx));
                body.child(form.clone()).child(self.feet(open, (t!(own.save), ready), cx))
            }
            Page::Module(form) => {
                let ready = form.update(cx, |form, cx| form.is_ready(cx));
                body.child(form.clone()).child(self.feet(open, (t!(own.save), ready), cx))
            }
            Page::Git(form) => {
                let ready = form.update(cx, |form, cx| !form.written(cx).0.is_empty());
                body.child(form.clone()).child(self.feet(open, (t!(own.bring), ready), cx))
            }
            Page::Approval(approval, _) => body.child(approval.clone()),
            Page::Look => match &open.key {
                Key::Rule(id) => {
                    let rule = own.rules.iter().find(|rule| rule.id == *id);
                    body.children(rule.map(|rule| self.rule_page(open, rule, cx)))
                }
                Key::Module(name, in_base) => {
                    let same = |one: &&Module| one.name == *name && one.in_base == *in_base;
                    let module = own.modules.iter().find(same);
                    body.children(module.map(|module| self.module_page(open, module, own, cx)))
                }
                Key::New => body,
            },
        }
    }

    fn rule_page(&self, open: &Open, rule: &Rule, cx: &mut Context<Self>) -> Div {
        let gone = rule.state == Standing::Removed;
        let note = if gone { t!(own.rule_gone) } else { t!(own.not_editable) };
        let all = div().flex().flex_col().gap_3().child(muted().text_size(SMALL).child(note));
        if open.removing {
            return all.child(self.removal(cx));
        }
        all.child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .when(!gone, |d| d.child(self.ask_removal(cx)))
                .child(self.cancel(cx)),
        )
    }

    fn module_page(&self, open: &Open, module: &Module, own: &Own, cx: &mut Context<Self>) -> Div {
        let note = |text: String| muted().text_size(SMALL).child(text);
        let runs = match (&module.command, &module.from) {
            (Some(command), _) => {
                let files = safe(&module.files.join(", "));
                let command = safe(&joined(command));
                let text = if files.is_empty() { command } else { format!("{command}\n{files}") };
                part("terminal", t!(own.runs), text, "")
            }
            (None, from) => {
                let commit = module.commit.as_deref().unwrap_or_default();
                let from = from.as_deref().unwrap_or_default();
                part("terminal", t!(own.runs), format!("{from}\n{commit}"), "")
            }
        };
        let trouble = module.text.as_ref().filter(|_| module.state == State::Unusable);
        let missing = module.state == State::Missing;
        let place = match (module.in_base, module.in_folder, own.base.as_deref()) {
            (true, false, Some(base)) => Some(t!(own.only_base, base = base)),
            (false, _, Some(base)) => Some(t!(own.only_folder, base = base)),
            _ => None,
        };
        let page = div()
            .flex()
            .flex_col()
            .gap_4()
            .children(trouble.map(|text| div().text_size(SMALL).child(text.clone())))
            .children(place.map(note))
            .child(runs)
            .children(reach(&module.places, module.network, module.sites.as_deref()));
        if open.removing {
            return page.child(self.removal(cx));
        }
        let name = module.name.clone();
        let revoke = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            let name = name.clone();
            this.act(move |folder, _| own::revoke(folder, &name), cx);
        };
        let bring = |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            this.act(|folder, _| own::bring(folder, None), cx);
        };
        let (key, whole) = (open.key.clone(), module.clone());
        let change = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.edit_module(key.clone(), Some(&whole), window, cx);
        };
        let (key, name) = (open.key.clone(), module.name.clone());
        let review = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            this.review(key.clone(), name.clone(), cx);
        };
        let accent = Look::Solid(COLOR_ACCENT_CERENKOV);
        let can_edit = module.draft().is_some();
        let locked = module.in_folder && !can_edit;
        page.children(locked.then(|| note(t!(own.not_editable).to_owned()))).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .when(module.in_folder, |d| d.child(self.ask_removal(cx)))
                .when(module.state == State::Approved, |d| {
                    d.child(self.press("revoke", t!(own.revoke), Look::Ghost, revoke, cx))
                })
                .child(div().flex_1())
                .child(self.press(
                    "close-own",
                    t!(common.close),
                    Look::Ghost,
                    |this, _, cx| this.close(cx),
                    cx,
                ))
                .when(can_edit, |d| {
                    d.child(self.press("change-own", t!(own.change), Look::Soft, change, cx))
                })
                .when(missing, |d| {
                    d.child(self.press("bring-own", t!(own.bring), accent, bring, cx))
                })
                .when(module.waits(), |d| {
                    d.child(self.press(
                        "review-here",
                        t!(own.review),
                        Look::Solid(COLOR_ACCENT_CERENKOV),
                        review,
                        cx,
                    ))
                }),
        )
    }

    fn row(
        &self,
        head: Head,
        key: &Key,
        press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Head { id, icon, color, name, badges, detail, end } = head;
        let is_open = self.is_open(key);
        let chevron = if is_open { "chevron-up" } else { "chevron-right" };
        let can = self.doing.is_none();
        let label = format!("{name}. {detail}");
        let end = end.map_or_else(
            || glyph(chevron, 14., COLOR_TEXT_MUTED).into_any_element(),
            IntoElement::into_any_element,
        );
        div()
            .id(id)
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .tab_index(0)
            .aria_label(label)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
            .when(can, |d| d.cursor_pointer().hover(|s| s.bg(veil(0.04))))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !can {
                    return;
                }
                if is_open { this.close(cx) } else { press(this, window, cx) }
            }))
            .child(div().flex_none().w(px(20.)).child(glyph(icon, 18., color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .child(div().min_w_0().font_weight(FontWeight::MEDIUM).child(name))
                            .children(badges),
                    )
                    .when(!is_open, |d| d.child(muted().text_size(SMALL).child(detail))),
            )
            .child(end)
    }

    fn rule_row(&self, ix: usize, rule: &Rule, own: &Own, cx: &mut Context<Self>) -> Div {
        let (color, state) = match rule.state {
            Standing::Applied => (COLOR_SEMANTIC_VERIFIED, t!(stardome.in_use).into()),
            Standing::Pending | Standing::Changed => {
                (COLOR_SEMANTIC_CHECKPOINT, to_base(own.base.as_deref()))
            }
            Standing::Removed => {
                let base = own.base.as_deref().unwrap_or_default();
                (COLOR_TEXT_MUTED, t!(own.still_there, base = base).into())
            }
        };
        let key = Key::Rule(rule.id.clone());
        let (whole, to) = (rule.clone(), key.clone());
        let press = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| match whole
            .can_edit()
        {
            true => this.edit_rule(to.clone(), whole.clone(), window, cx),
            false => this.show(to.clone(), Page::Look, cx),
        };
        let badge = badge(state, color).text_size(SMALL);
        let row = self.row(
            Head {
                id: ("own-rule", ix),
                icon: "search",
                color: COLOR_TEXT_MUTED,
                name: safe(&rule.message),
                badges: vec![badge],
                detail: detail(rule),
                end: None,
            },
            &key,
            press,
            cx,
        );
        self.with_page(row, &key, own, cx)
    }

    fn module_row(&self, ix: usize, module: &Module, own: &Own, cx: &mut Context<Self>) -> Div {
        let yellow = COLOR_SEMANTIC_CHECKPOINT;
        let (color, state) = match module.state {
            State::Approved => (COLOR_SEMANTIC_VERIFIED, t!(own.approved)),
            State::Pending => (yellow, t!(own.waits)),
            State::Changed => (yellow, t!(own.has_changed)),
            State::Missing => (yellow, t!(own.to_bring)),
            State::Unusable => (COLOR_TEXT_MUTED, t!(own.unusable)),
        };
        let date = module.last_approval.as_deref().unwrap_or_default();
        let detail = match module.state {
            State::Approved => {
                let net = match module.net() {
                    Net::Closed => t!(own.no_network),
                    Net::Sites(_) => t!(own.some_sites),
                    Net::Open => t!(own.whole_network),
                };
                t!(own.approved_on, date = date, network = net.to_lowercase())
            }
            State::Pending => t!(own.never_run).to_owned(),
            State::Changed => t!(own.stopped, date = date),
            State::Missing => t!(own.to_bring_note).to_owned(),
            State::Unusable => module.text.clone().unwrap_or_default(),
        };
        let mut badges = vec![badge(state, color).text_size(SMALL)];
        if !module.in_base && own.base.is_some() {
            badges.push(badge(to_base(own.base.as_deref()), COLOR_TEXT_MUTED).text_size(SMALL));
        }
        let key = Key::Module(module.name.clone(), module.in_base);
        let to = key.clone();
        let look = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            this.show(to.clone(), Page::Look, cx);
        };
        let review = (module.waits() && !self.is_open(&key)).then(|| {
            let (key, name, can) = (key.clone(), module.name.clone(), self.doing.is_none());
            button(("review-own", ix), t!(own.review), Look::Soft, can).on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.review(key.clone(), name.clone(), cx);
                },
            ))
        });
        let row = self.row(
            Head {
                id: ("own-module", ix),
                icon: "code",
                color: if module.waits() { yellow } else { COLOR_TEXT_MUTED },
                name: module.name.clone(),
                badges,
                detail,
                end: review,
            },
            &key,
            look,
            cx,
        );
        self.with_page(row, &key, own, cx)
    }

    fn with_page(&self, row: Stateful<Div>, key: &Key, own: &Own, cx: &mut Context<Self>) -> Div {
        let open = self.open.as_ref().filter(|open| open.key == *key);
        div()
            .when(open.is_some(), |d| d.bg(veil(0.04)))
            .child(row)
            .children(open.map(|open| self.page(open, own, cx)))
    }

    fn new_one(&self, own: &Own, cx: &mut Context<Self>) -> Option<Div> {
        let open = self.open.as_ref().filter(|open| open.key == Key::New)?;
        let (icon, title) = match open.page {
            Page::Rule(..) => ("search", t!(own.new_rule)),
            Page::Module(_) => ("code", t!(own.new_module)),
            _ => ("branch", t!(own.new_from_git)),
        };
        let head = div()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_none().w(px(20.)).child(glyph(icon, 18., COLOR_ACCENT_CERENKOV)))
            .child(div().font_weight(FontWeight::MEDIUM).child(title));
        Some(div().bg(veil(0.04)).child(head).child(self.page(open, own, cx)))
    }

    fn alone(&self, detail: String, can: bool, cx: &mut Context<Self>) -> Div {
        let icon = glyph("search", 18., COLOR_TEXT_MUTED).into_any_element();
        let row = line(icon, t!(own.title), detail);
        lines(vec![row.when(can, |row| row.child(self.add_button(true, cx)))])
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        let own = match &self.own {
            None => return self.alone(t!(stardome.reading).into(), false, cx),
            Some(Err(Snag::Older)) => return self.alone(t!(own.older).into(), false, cx),
            Some(Err(snag)) => return self.alone(snag.to_string(), false, cx),
            Some(Ok(own)) => own,
        };
        let broken = !own.mistakes.is_empty();
        if own.is_empty() && self.open.is_none() {
            let detail = if broken { t!(own.broken) } else { t!(own.about) };
            return self.alone(detail.into(), !broken, cx);
        }
        let mut all: Vec<_> = self.new_one(own, cx).into_iter().collect();
        let refused = self.refused.as_ref().filter(|_| self.open.is_none());
        all.extend(refused.map(|snag| div().p_3().child(fault(&snag.to_string()))));
        if broken {
            let note = muted().text_size(SMALL).child(t!(own.broken));
            all.push(div().px_4().py_3().child(note));
        }
        let rules = own.rules.iter().enumerate();
        all.extend(rules.map(|(ix, rule)| self.rule_row(ix, rule, own, cx)));
        let modules = own.modules.iter().enumerate();
        all.extend(modules.map(|(ix, module)| self.module_row(ix, module, own, cx)));
        let can = !broken && self.doing.is_none();
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(heading(t!(own.title)))
            .child(self.add_button(can, cx));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(head)
            .child(lines(all))
            .child(muted().text_size(SMALL).child(t!(own.note)))
    }
}

impl Render for OwnView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(self.body(cx)).children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}
