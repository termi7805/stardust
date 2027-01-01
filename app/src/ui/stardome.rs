use std::{path::PathBuf, time::Duration};

use gpui::{
    Context, Div, ElementId, Entity, FontWeight, SharedString, Stateful, Task, Window, div,
    prelude::*,
};
use stardust_core::ProjectId;
use stardust_texts::t;

use super::{
    ShowSettings, ShowStardome, act,
    history::HistoryView,
    levels::{Levels, blocks_of},
    own::{OwnView, Saved},
    reviews::reviews,
    settings::{WIDTH, line, lines, section},
    supplies::{Downloads, Step, downloads},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Model},
    review::{self, Level, MAX_NAME, MAX_TEXT, Trouble},
    rules::{Action, Change, Dismissal, Module, Place, Rules, Scope, Snag},
    scale,
    settings::Settings,
    supplies::{State, Supplies, megabytes},
    text::{clean, live},
    theme::*,
};

mod install;
mod phase;

use install::{Getting, Installed};

const WORDS: f32 = 200.;
const NAME: f32 = 180.;
const MOST_COMPARED: usize = 30;
const STALE: Duration = Duration::from_millis(400);

type Finding = (String, String);

pub struct StardomeView {
    model: Entity<Model>,
    findings: Findings,
    version: Option<Result<String, Trouble>>,
    installed: Installed,
    getting: Getting,
    looking: Option<Task<()>>,
    project: Option<ProjectId>,
    different: Option<Vec<String>>,
    comparing: Option<Task<()>>,
    pub levels: Levels,
    rules: Option<Result<Rules, Snag>>,
    reading: Option<Task<()>>,
    waiting: Option<Task<()>>,
    changing: Option<Task<()>>,
    refused: Option<Snag>,
    removing: Option<Finding>,
    downloads: Entity<Downloads>,
    downloaded: usize,
    supplies: Option<Result<Supplies, Snag>>,
    counting: Option<Task<()>>,
    dropping: bool,
    history: Entity<HistoryView>,
    own: Entity<OwnView>,
}

#[derive(Clone, Copy)]
struct Findings {
    on: bool,
    from: Level,
    in_code: bool,
    in_tree: bool,
    on_finish: bool,
}

impl Findings {
    fn of(settings: &Settings) -> Self {
        Self {
            on: settings.findings,
            from: settings.findings_from,
            in_code: !settings.findings_off_code,
            in_tree: !settings.findings_off_tree,
            on_finish: !settings.finish_review_off,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picked {
    Yes,
    Inherited,
    No,
}

struct Choice {
    label: &'static str,
    about: Option<SharedString>,
    state: Picked,
    change: Change,
}

impl Picked {
    fn of(is_value: bool, inherits: bool) -> Self {
        match (is_value, inherits) {
            (true, false) => Self::Yes,
            (true, true) => Self::Inherited,
            (false, _) => Self::No,
        }
    }
}

fn default_value(value: &str) -> SharedString {
    t!(stardome.default_value, value = value).into()
}

fn label_of(action: Action) -> &'static str {
    match action {
        Action::Block => t!(stardome.block),
        Action::Warn => t!(stardome.warn),
        Action::Off => t!(stardome.skip),
    }
}

fn words(name: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w(px(WORDS))
        .child(div().font_weight(FontWeight::MEDIUM).child(name.into()))
        .child(muted().text_size(SMALL).child(detail.into()))
}

fn shape(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    about: Option<SharedString>,
    state: Picked,
    can: bool,
) -> Stateful<Div> {
    let on = state == Picked::Yes;
    tab(id, label, on)
        .aria_selected(on)
        .when(state == Picked::Inherited, |b| b.bg(veil(0.04)).text_color(COLOR_TEXT_PRIMARY))
        .when_some(about, |b, about| {
            b.aria_label(about.clone()).tooltip(move |_, cx| tip_view(about.clone(), cx))
        })
        .when(!can, |b| b.opacity(0.45).cursor_default())
}

fn wide() -> Div {
    div().px_4().py_3().flex().flex_wrap().items_center().gap_3()
}

fn plain(text: impl Into<SharedString>) -> Div {
    div().px_4().py_3().child(muted().child(text.into()))
}

fn mistakes(title: &str, all: &[String]) -> Option<Div> {
    let first = all.first()?;
    let list = all.iter().skip(1).fold(first.clone(), |list, one| format!("{list}\n{one}"));
    Some(div().p_3().child(fault(&format!("{title}\n{list}"))))
}

impl StardomeView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SESSIONS | Changes::STATUS | Changes::PROJECTS, cx);
        let history = cx.new(|_| HistoryView::new());
        cx.observe(&history, |_, _, cx| cx.notify()).detach();
        let own = cx.new(|_| OwnView::new());
        cx.subscribe(&own, |this, _, _: &Saved, cx| this.read(cx)).detach();
        let downloads = downloads(cx);
        cx.observe(&downloads, |this, downloads, cx| {
            let finished = downloads.read(cx).finished;
            if std::mem::replace(&mut this.downloaded, finished) != finished {
                this.count(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            model,
            findings: Findings::of(&Settings::load()),
            version: None,
            installed: Installed::default(),
            getting: Getting::default(),
            looking: None,
            project: None,
            different: None,
            comparing: None,
            levels: Levels::new(cx),
            rules: None,
            reading: None,
            waiting: None,
            changing: None,
            refused: None,
            removing: None,
            downloaded: downloads.read(cx).finished,
            downloads,
            supplies: None,
            counting: None,
            dropping: false,
            history,
            own,
        }
    }

    fn enter_own(&self, cx: &mut Context<Self>) {
        let projects = &self.model.read(cx).projects;
        let same = projects.iter().find(|project| Some(project.id) == self.project);
        let project = same.filter(|_| self.findings.on);
        let project = project.map(|project| (project.repo.clone(), clean(&project.name, MAX_NAME)));
        self.own.update(cx, |own, cx| own.enter(project, cx));
    }

    fn remember(&self, cx: &mut Context<Self>) {
        if self.findings.on {
            let place = self.chosen(cx);
            self.history.update(cx, |history, cx| history.enter(place, cx));
        }
    }

    pub fn enter(&mut self, cx: &mut Context<Self>) {
        (self.refused, self.removing, self.dropping) = (None, None, false);
        self.different = None;
        self.look(cx);
        self.read(cx);
        self.count(cx);
        self.remember(cx);
        self.enter_own(cx);
        cx.notify();
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        let found = cx.background_spawn(async { (Installed::look(), review::version()) });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let (installed, version) = found.await;
            let _ = this.update(cx, |this, cx| {
                (this.installed, this.version) = (installed, Some(version));
                this.looking = None;
                cx.notify();
            });
        }));
    }

    fn chosen(&self, cx: &Context<Self>) -> Place {
        let projects = &self.model.read(cx).projects;
        let same = projects.iter().find(|project| Some(project.id) == self.project);
        same.map_or(Place::Default, |project| Place::Project(project.repo.clone()))
    }

    fn folder(&self, cx: &Context<Self>) -> Option<PathBuf> {
        match self.chosen(cx) {
            Place::Default => None,
            Place::Project(folder) => Some(folder),
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        if !self.findings.on {
            (self.rules, self.reading) = (None, None);
            return;
        }
        let place = self.chosen(cx);
        if place == Place::Default {
            self.project = None;
        }
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STALE).await;
            let _ = this.update(cx, |this, cx| {
                if this.reading.is_some() {
                    this.rules = None;
                    cx.notify();
                }
            });
        }));
        let rules = cx.background_spawn(async move { Rules::read(&place) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let rules = rules.await;
            let _ = this.update(cx, |this, cx| {
                (this.rules, this.reading) = (Some(rules), None);
                this.compare(cx);
                cx.notify();
            });
        }));
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let is_ready = matches!(&self.rules, Some(Ok(rules)) if rules.scope == Scope::Default);
        if !is_ready || self.different.is_some() {
            return;
        }
        let projects = self.model.read(cx).projects.iter().take(MOST_COMPARED);
        let projects: Vec<_> = projects.map(|p| (p.name.clone(), p.repo.clone())).collect();
        self.comparing = Some(cx.spawn(async move |this, cx| {
            let mut different = Vec::new();
            for (name, folder) in projects {
                let rules = async move { Rules::read(&Place::Project(folder)) };
                let rules = cx.background_spawn(rules).await;
                if rules.is_ok_and(|rules| rules.has_own()) {
                    different.push(clean(&name, MAX_NAME));
                }
            }
            let _ = this.update(cx, |this, cx| {
                (this.different, this.comparing) = (Some(different), None);
                cx.notify();
            });
        }));
    }

    fn choose(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.changing.is_none() && self.project != project {
            self.project = project;
            (self.refused, self.removing) = (None, None);
            (self.supplies, self.dropping) = (None, false);
            self.read(cx);
            self.count(cx);
            self.remember(cx);
            self.enter_own(cx);
            cx.notify();
        }
    }

    fn count(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(cx).filter(|_| self.findings.on) else {
            (self.supplies, self.counting) = (None, None);
            return;
        };
        let supplies = cx.background_spawn(async move { Supplies::read(&folder) });
        self.counting = Some(cx.spawn(async move |this, cx| {
            let supplies = supplies.await;
            let _ = this.update(cx, |this, cx| {
                (this.supplies, this.counting) = (Some(supplies), None);
                cx.notify();
            });
        }));
    }

    fn install(&mut self, kinds: Vec<String>, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder(cx) {
            self.downloads.update(cx, |downloads, cx| downloads.start(folder, kinds, cx));
        }
    }

    fn drop_supplies(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(cx) else { return };
        (self.dropping, self.supplies) = (false, None);
        let done = cx.background_spawn(async move { Supplies::remove(&folder) });
        self.counting = Some(cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(snag) = done {
                    act(&this.model, cx, |m| m.fail(live!(supplies.not_removed, reason = snag)));
                }
                this.downloads.update(cx, |downloads, cx| downloads.renew(cx));
            });
        }));
        cx.notify();
    }

    fn write(
        &mut self,
        write: impl FnOnce(&Place) -> Result<(), Snag> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.changing.is_some() || self.reading.is_some() {
            return;
        }
        let place = self.chosen(cx);
        (self.refused, self.removing) = (None, None);
        if place != Place::Default {
            (self.different, self.comparing) = (None, None);
        }
        let done = cx.background_spawn(async move {
            let written = write(&place);
            (written, Rules::read(&place))
        });
        self.changing = Some(cx.spawn(async move |this, cx| {
            let (written, rules) = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.refused, this.rules, this.changing) = (written.err(), Some(rules), None);
                this.own.update(cx, |own, cx| own.read(cx));
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        self.write(move |place| Rules::change(place, &change), cx);
    }

    fn set(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        change(&mut settings);
        self.findings = Findings::of(&settings);
        if let Err(e) = settings.save() {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
        reviews(&self.model, cx).update(cx, |reviews, cx| reviews.set_up(cx));
        cx.notify();
    }

    fn turn(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set(|settings| settings.findings = on, cx);
        self.enter(cx);
    }

    fn version(&self) -> String {
        match &self.version {
            None => t!(stardome.looking).to_owned(),
            Some(Ok(version)) => t!(stardome.installed, version = version),
            Some(Err(Trouble::Missing)) => t!(install.none).to_owned(),
            Some(Err(trouble)) => trouble.to_string(),
        }
    }

    pub fn card(&self, cx: &mut Context<Self>) -> Div {
        let color = if self.findings.on { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let icon = glyph("dome", 20., color).into_any_element();
        let title = line(icon, "Stardome", self.version());
        let set_up = button("set-up", t!(stardome.configure), Look::Soft, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowStardome), cx));
        let missing = matches!(self.version, Some(Err(Trouble::Missing)));
        let title = title
            .when(self.findings.on || !missing, |title| title.child(self.use_it(cx)).child(set_up));
        lines([title].into_iter().chain(self.getting(cx)).collect())
    }

    fn use_it(&self, cx: &mut Context<Self>) -> Div {
        self.switch("stardome", self.findings.on, Self::turn, cx)
    }

    fn switch(
        &self,
        id: &'static str,
        now: bool,
        change: fn(&mut Self, bool, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let options = [(true, t!(stardome.on)), (false, t!(stardome.off))];
        div().flex_none().flex().gap_1().children(options.map(|(on, label)| {
            tab((id, on as usize), label, now == on)
                .on_click(cx.listener(move |this, _, _, cx| change(this, on, cx)))
        }))
    }

    fn shown(&self, cx: &mut Context<Self>) -> Div {
        let Findings { from, in_code, in_tree, .. } = self.findings;
        let icon = |name| glyph(name, 20., COLOR_TEXT_MUTED).into_any_element();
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
        let level = line(
            icon("finding-medium"),
            t!(stardome.severity),
            t!(stardome.severity_note).to_owned(),
        );
        let code = line(icon("file"), t!(stardome.in_code), t!(stardome.in_code_note).to_owned());
        let tree = line(icon("folder"), t!(stardome.in_tree), t!(stardome.in_tree_note).to_owned());
        let set_code = |this: &mut Self, on: bool, cx: &mut Context<Self>| {
            this.set(|settings| settings.findings_off_code = !on, cx)
        };
        let set_tree = |this: &mut Self, on: bool, cx: &mut Context<Self>| {
            this.set(|settings| settings.findings_off_tree = !on, cx)
        };
        lines(vec![
            level.child(div().flex_none().flex().gap_1().children(levels)),
            code.child(self.switch("code", in_code, set_code, cx)),
            tree.child(self.switch("tree", in_tree, set_tree, cx)),
        ])
    }

    fn moment(&self, cx: &mut Context<Self>) -> Div {
        let icon = glyph("dome", 20., COLOR_TEXT_MUTED).into_any_element();
        let row = line(icon, t!(stardome.on_finish), t!(stardome.on_finish_note).to_owned());
        let set = |this: &mut Self, on: bool, cx: &mut Context<Self>| {
            this.set(|settings| settings.finish_review_off = !on, cx)
        };
        lines(vec![row.child(self.switch("on-finish", self.findings.on_finish, set, cx))])
    }

    fn projects(&self, cx: &mut Context<Self>) -> Div {
        let projects = &self.model.read(cx).projects;
        let projects = projects.iter().map(|p| (Some(p.id), p.name.clone()));
        let default = (None, t!(stardome.for_all).to_owned());
        let all: Vec<_> = std::iter::once(default).chain(projects).collect();
        wide().gap_1().py_2().px_2().children(all.into_iter().enumerate().map(
            |(ix, (id, name))| {
                let on = self.project == id;
                tab(("project", ix), "", on)
                    .aria_label(name.clone())
                    .aria_selected(on)
                    .child(div().when(id.is_some(), |d| d.max_w(px(NAME))).truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(id, cx)))
            },
        ))
    }

    fn standing(&self, rules: &Rules, can: bool, cx: &mut Context<Self>) -> Div {
        let is_new = rules.profile_from.is_some();
        let (color, text) = match &rules.base {
            _ if rules.scope == Scope::Default => {
                (COLOR_SEMANTIC_VERIFIED, t!(stardome.all_projects).to_owned())
            }
            None => (COLOR_SEMANTIC_CHECKPOINT, t!(stardome.no_base).to_owned()),
            Some(base) if !rules.applied => {
                (COLOR_SEMANTIC_CHECKPOINT, t!(stardome.pending, base = base))
            }
            Some(_) if is_new && !rules.has_own() => {
                (COLOR_TEXT_MUTED, t!(stardome.follows_all).to_owned())
            }
            Some(_) if !rules.exists => (COLOR_TEXT_MUTED, t!(stardome.defaults).to_owned()),
            Some(base) => (COLOR_SEMANTIC_VERIFIED, t!(stardome.applied, base = base)),
        };
        let more = match (rules.scope, rules.exceptions.len()) {
            (Scope::Default, _) => match self.different.as_deref() {
                None | Some([]) => None,
                Some(names) => Some(t!(stardome.different, names = names.join(", "))),
            },
            (_, 0) => None,
            (_, 1) => Some(t!(stardome.one_exception, file = rules.file)),
            (_, n) => Some(t!(stardome.exceptions, n = n, file = rules.file)),
        };
        let clear = rules.has_own().then(|| {
            button("all-default", t!(stardome.all_default), Look::Soft, can).on_click(cx.listener(
                move |this, _, _, cx| {
                    if can {
                        this.change(Change::All, cx);
                    }
                },
            ))
        });
        div()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .child(dot(color).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(SMALL)
                    .child(text)
                    .children(more.map(|text| muted().child(text))),
            )
            .children(clear)
    }

    fn options(
        &self,
        id: impl Fn(usize) -> (SharedString, usize),
        options: Vec<Choice>,
        can: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex_none().flex().gap_1().children(options.into_iter().enumerate().map(
            |(ix, Choice { label, about, state, change })| {
                let on = state == Picked::Yes;
                shape(id(ix), label, about, state, can).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if can && !on {
                            this.change(change.clone(), cx);
                        }
                    },
                ))
            },
        ))
    }

    fn module(&self, module: &Module, rules: &Rules, can: bool, cx: &mut Context<Self>) -> Div {
        let Module { name, title, about, action, own, followed, .. } = module;
        let followed = followed.filter(|_| rules.scope == Scope::Project);
        let told = |action| match action {
            Action::Block => blocks_of(rules.profile),
            _ => label_of(action),
        };
        let usual = Choice {
            label: if followed.is_some() { t!(stardome.default) } else { t!(stardome.by_level) },
            about: followed.map(|followed| default_value(told(followed))),
            state: if *own { Picked::No } else { Picked::Yes },
            change: Change::Module(name.clone(), None),
        };
        let each = [Action::Block, Action::Warn, Action::Off].map(|one| Choice {
            label: told(one),
            about: None,
            state: Picked::of(*action == one, !own),
            change: Change::Module(name.clone(), Some(one)),
        });
        let options = std::iter::once(usual).chain(each).collect();
        let id = SharedString::from(name.clone());
        wide().child(words(title.clone(), about.clone())).child(self.options(
            move |ix| (id.clone(), ix),
            options,
            can,
            cx,
        ))
    }

    fn ignored(&self, rules: &Rules, can: bool, cx: &mut Context<Self>) -> Div {
        let follows = rules.follows(rules.ignored_settings_from);
        let followed = rules.followed.as_ref().filter(|_| rules.scope == Scope::Project);
        let usual = followed.map(|followed| Choice {
            label: t!(stardome.default),
            about: Some(default_value(label_of(followed.ignored_settings))),
            state: if follows { Picked::Yes } else { Picked::No },
            change: Change::Ignored(None),
        });
        let each = [Action::Warn, Action::Block].map(|one| Choice {
            label: label_of(one),
            about: None,
            state: Picked::of(rules.ignored_settings == one, follows),
            change: Change::Ignored(Some(one)),
        });
        let options = usual.into_iter().chain(each).collect();
        let options = self.options(|ix| ("ignored".into(), ix), options, can, cx);
        wide().child(words(t!(stardome.ignored), t!(stardome.ignored_note))).child(options)
    }

    fn rules(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut all = vec![self.projects(cx)];
        let refused = self.refused.as_ref().map(|snag| div().p_3().child(fault(&snag.to_string())));
        match &self.rules {
            None => all.push(plain(t!(stardome.reading))),
            Some(Err(Snag::Older)) => all.push(plain(t!(stardome.older))),
            Some(Err(snag)) => all.push(div().p_3().child(fault(&snag.to_string()))),
            Some(Ok(rules)) => {
                let can = self.changing.is_none();
                let default = rules.default.as_ref();
                all.extend(refused);
                let broken = t!(stardome.broken_default);
                all.extend(default.and_then(|default| mistakes(broken, &default.mistakes)));
                let title = match rules.scope {
                    Scope::Default => broken.to_owned(),
                    Scope::Project => t!(stardome.mistakes, file = rules.file),
                };
                if let Some(broken) = mistakes(&title, &rules.mistakes) {
                    all.push(broken);
                    return lines(all);
                }
                all.push(self.standing(rules, can, cx));
                all.push(self.levels(rules, can, window, cx));
                all.extend(rules.modules.iter().map(|module| self.module(module, rules, can, cx)));
                all.push(self.ignored(rules, can, cx));
            }
        }
        lines(all)
    }

    fn supplies(&self, cx: &mut Context<Self>) -> Div {
        let known = match &self.supplies {
            Some(Err(snag)) => return lines(vec![plain(snag.to_string())]),
            Some(Ok(supplies)) => Some(supplies),
            None => None,
        };
        let downloads = self.downloads.read(cx);
        let (told, bar, hint) = (downloads.told(), downloads.bar(), downloads.hint);
        let stopping = downloads.is_stopping();
        let failed = match &downloads.step {
            Step::Failed(reason) => Some(reason.clone()),
            _ => None,
        };
        let head = |detail: String| wide().child(words(t!(supplies.name), detail));
        if let Some(told) = told {
            let stop = button("stop-download", t!(common.cancel), Look::Soft, !stopping).on_click(
                cx.listener(|this, _, _, cx| {
                    this.downloads.update(cx, |downloads, cx| downloads.stop(cx));
                }),
            );
            let bar = bar.map(|bar| bar.w_full());
            return lines(vec![head(told).child(stop).children(bar)]);
        }
        let Some(supplies) = known else { return lines(vec![plain(t!(stardome.reading))]) };
        let state = supplies.state();
        let size = |bytes: Option<u64>| megabytes(bytes.unwrap_or_default());
        let used = megabytes(supplies.size);
        let (date, days) = supplies.oldest().unwrap_or_default();
        let kinds = |names: &[String]| names.join(", ");
        let detail = match state {
            State::Unusable => t!(supplies.unusable).to_owned(),
            State::Unneeded => t!(supplies.unneeded).to_owned(),
            State::Absent => {
                let needed = kinds(&supplies.missing);
                t!(supplies.absent, kinds = needed, size = size(supplies.install))
            }
            State::Partial if supplies.missing.is_empty() => {
                t!(supplies.no_scanner, size = size(supplies.install))
            }
            State::Partial => {
                let missing = kinds(&supplies.missing);
                t!(supplies.partial, kinds = missing, size = size(supplies.install))
            }
            State::Old => t!(supplies.old, date = date, days = days),
            State::Good => t!(supplies.good, date = date, size = used.clone()),
        };
        let accent = Look::Solid(COLOR_ACCENT_CERENKOV);
        let missing = supplies.missing.clone();
        let fetch = |id, label, look, kinds: Vec<String>| {
            button(id, label, look, true)
                .on_click(cx.listener(move |this, _, _, cx| this.install(kinds.clone(), cx)))
        };
        let main = match state {
            _ if failed.is_some() || self.dropping => None,
            State::Absent | State::Partial => {
                Some(fetch("install", t!(supplies.install), accent, missing))
            }
            State::Old => Some(fetch("update", t!(supplies.update), accent, vec![])),
            State::Good => Some(fetch("update", t!(supplies.update), Look::Soft, vec![])),
            State::Unusable | State::Unneeded => None,
        };
        let row = head(detail).children(main);
        let row = row.when(supplies.size > 0 && !self.dropping, |row| {
            row.child(self.drop_button("ask-drop", Look::Ghost, true, cx))
        });
        let asked = self.dropping.then(|| {
            let ask = div().flex_1().min_w(px(WORDS)).text_size(SMALL);
            let keep = button("keep-supplies", t!(common.cancel), Look::Ghost, true).on_click(
                cx.listener(|this, _, _, cx| {
                    this.dropping = false;
                    cx.notify();
                }),
            );
            wide()
                .child(ask.child(t!(supplies.ask_remove, size = used)))
                .child(keep)
                .child(self.drop_button("drop", Look::Solid(COLOR_SEMANTIC_FAULT), false, cx))
        });
        let failed = failed.filter(|_| state != State::Unneeded).map(|reason| {
            let again = button("retry", t!(supplies.retry), Look::Soft, true).on_click(
                cx.listener(|this, _, _, cx| {
                    this.downloads.update(cx, |downloads, cx| downloads.retry(cx));
                }),
            );
            let close = button("forget", t!(common.close), Look::Ghost, true).on_click(
                cx.listener(|this, _, _, cx| {
                    this.downloads.update(cx, |downloads, cx| downloads.forget(cx));
                }),
            );
            let told = div().flex_1().min_w(px(WORDS)).text_color(COLOR_SEMANTIC_FAULT);
            wide().child(told.text_size(SMALL).child(reason)).child(close).child(again)
        });
        let show_hint = |this: &mut Self, on: bool, cx: &mut Context<Self>| {
            let model = this.model.clone();
            this.downloads.update(cx, |downloads, cx| downloads.show_hint(on, &model, cx));
        };
        let hint = (state == State::Absent || !hint).then(|| {
            wide()
                .child(words(t!(supplies.remind), t!(supplies.remind_note)))
                .child(self.switch("hint", hint, show_hint, cx))
        });
        lines([Some(row), asked, failed, hint].into_iter().flatten().collect())
    }

    fn drop_button(
        &self,
        id: &'static str,
        look: Look,
        asks: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        button(id, t!(stardome.remove), look, true).on_click(cx.listener(move |this, _, _, cx| {
            if asks {
                this.dropping = true;
                cx.notify();
            } else {
                this.drop_supplies(cx);
            }
        }))
    }

    fn dismissal(&self, ix: usize, entry: &Dismissal, can: bool, cx: &mut Context<Self>) -> Div {
        let (color, state) = match entry {
            Dismissal { expired: true, .. } => (COLOR_TEXT_MUTED, t!(stardome.expired)),
            Dismissal { applied: true, .. } => (COLOR_SEMANTIC_VERIFIED, t!(stardome.in_use)),
            _ => (COLOR_SEMANTIC_CHECKPOINT, t!(stardome.to_base)),
        };
        let name = entry.name.as_ref().unwrap_or(&entry.rule).clone();
        let until = entry.expires.as_ref().map(|date| t!(stardome.until, date = date));
        let removing = self.removing.as_ref().is_some_and(|(id, path)| entry.is(id, path));
        let about = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
                    .child(badge(state, color).text_size(SMALL)),
            )
            .child(muted().text_size(SMALL).child(clean(&entry.path, MAX_TEXT)))
            .child(div().text_size(SMALL).child(entry.reason.clone()))
            .children(until.map(|until| muted().text_size(SMALL).child(until)));
        let key = (entry.finding.clone(), entry.path.clone());
        let ask = key.clone();
        let row = div().px_4().py_3().flex().items_center().gap_3().child(about);
        if !removing {
            let remove = button(("remove", ix), t!(stardome.remove), Look::Soft, can);
            return row.child(remove.on_click(cx.listener(move |this, _, _, cx| {
                if can {
                    this.removing = Some(ask.clone());
                    cx.notify();
                }
            })));
        }
        row.child(button(("keep", ix), t!(common.cancel), Look::Ghost, true).on_click(cx.listener(
            |this, _, _, cx| {
                this.removing = None;
                cx.notify();
            },
        )))
        .child(
            button(("drop", ix), t!(stardome.remove), Look::Solid(COLOR_SEMANTIC_FAULT), can)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (finding, path) = key.clone();
                    this.write(move |place| Rules::restore(&place.folder(), &finding, &path), cx);
                })),
        )
    }

    fn dismissals(&self, rules: &Rules, cx: &mut Context<Self>) -> Div {
        let dismissals = &rules.dismissals;
        let title = t!(stardome.mistakes, file = dismissals.file);
        if let Some(mistakes) = mistakes(&title, &dismissals.mistakes) {
            return lines(vec![mistakes]);
        }
        let can = self.changing.is_none();
        let entries = dismissals.entries.iter().enumerate();
        let mut all: Vec<_> =
            entries.map(|(ix, entry)| self.dismissal(ix, entry, can, cx)).collect();
        if all.is_empty() {
            all.push(plain(t!(stardome.no_dismissals)));
        }
        if dismissals.left_out > 0 {
            let more = t!(stardome.more, n = dismissals.left_out, file = dismissals.file);
            all.push(plain(more));
        }
        lines(all)
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = section(t!(stardome.shown), t!(stardome.shown_note), self.shown(cx));
        let used = self.phase_is_used(cx);
        if !self.findings.on {
            return used.then(|| self.phase(true, cx)).into_iter().collect();
        }
        if !matches!(self.version, Some(Ok(_))) {
            return [Some(shown), used.then(|| self.phase(true, cx))]
                .into_iter()
                .flatten()
                .collect();
        }
        let rules_note = match self.project {
            Some(_) => t!(stardome.rules_note),
            None => t!(stardome.default_note),
        };
        let rules = section(t!(stardome.rules), rules_note, self.rules(window, cx));
        let dismissals = self.rules.as_ref().and_then(|rules| rules.as_ref().ok());
        let dismissals = dismissals.filter(|rules| rules.scope == Scope::Project);
        let dismissals = dismissals.map(|rules| {
            let body = self.dismissals(rules, cx);
            section(t!(stardome.dismissals), t!(stardome.dismissals_note), body)
        });
        let moment = section(t!(stardome.moment), t!(stardome.moment_note), self.moment(cx));
        let mut all = vec![moment, shown, rules, self.phase(false, cx)];
        if self.project.is_some() {
            all.push(div().child(self.own.clone()));
            all.push(section(t!(supplies.title), t!(supplies.note), self.supplies(cx)));
        }
        all.extend(dismissals);
        all.push(div().child(self.history.clone()));
        all
    }
}

impl Render for StardomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = scale::scroll("stardome-scroll", window, cx);
        let back = icon_button("back", "back", t!(stardome.back), Look::Ghost, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowSettings), cx));
        let title = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(22.))
                    .line_height(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Stardome"),
            )
            .child(muted().child(t!(stardome.about)))
            .child(muted().text_size(SMALL).child(self.version()));
        let head = div()
            .flex()
            .items_center()
            .gap_4()
            .child(back)
            .child(painted("stardome", 56.))
            .child(title)
            .child(self.use_it(cx));
        div().id("stardome").size_full().track_scroll(&scroll).overflow_y_scroll().child(
            div()
                .mx_auto()
                .w(px(WIDTH))
                .max_w_full()
                .px_4()
                .py_8()
                .flex()
                .flex_col()
                .gap_8()
                .child(head)
                .children(self.body(window, cx)),
        )
    }
}
