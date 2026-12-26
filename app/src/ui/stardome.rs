use std::path::PathBuf;

use gpui::{Context, Div, Entity, FontWeight, SharedString, Task, Window, div, prelude::*, px};
use stardust_core::ProjectId;
use stardust_texts::t;

use super::{
    ShowSettings, ShowStardome, act,
    settings::{WIDTH, line, lines, section},
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Model},
    review::{self, Level, MAX_TEXT, Trouble},
    rules::{Action, Change, Dismissal, Module, Profile, Rules, Snag, Tool},
    settings::Settings,
    text::{clean, live},
    theme::*,
};

const WORDS: f32 = 200.;
const NAME: f32 = 180.;

type Finding = (String, String);

pub struct StardomeView {
    model: Entity<Model>,
    findings: Findings,
    version: Option<Result<String, Trouble>>,
    tool: Option<Result<Tool, Snag>>,
    looking: Option<Task<()>>,
    downloading: Option<Task<()>>,
    undelivered: Option<Snag>,
    project: Option<ProjectId>,
    rules: Option<Result<Rules, Snag>>,
    reading: Option<Task<()>>,
    changing: Option<Task<()>>,
    refused: Option<Snag>,
    removing: Option<Finding>,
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

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.)
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

fn title_of(profile: Profile) -> (&'static str, &'static str) {
    match profile {
        Profile::Basic => (t!(stardome.basic), t!(stardome.basic_note)),
        Profile::Recommended => (t!(stardome.recommended), t!(stardome.recommended_note)),
        Profile::Strict => (t!(stardome.strict), t!(stardome.strict_note)),
    }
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

fn wide() -> Div {
    div().px_4().py_3().flex().flex_wrap().items_center().gap_3()
}

fn plain(text: impl Into<SharedString>) -> Div {
    div().px_4().py_3().child(muted().child(text.into()))
}

fn mistakes(file: &str, all: &[String]) -> Option<Div> {
    let first = all.first()?;
    let list = all.iter().skip(1).fold(first.clone(), |list, one| format!("{list}\n{one}"));
    Some(div().p_3().child(fault(&format!("{}\n{list}", t!(stardome.mistakes, file = file)))))
}

impl StardomeView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SESSIONS | Changes::STATUS, cx);
        Self {
            model,
            findings: Findings::of(&Settings::load()),
            version: None,
            tool: None,
            looking: None,
            downloading: None,
            undelivered: None,
            project: None,
            rules: None,
            reading: None,
            changing: None,
            refused: None,
            removing: None,
        }
    }

    pub fn enter(&mut self, cx: &mut Context<Self>) {
        (self.refused, self.removing) = (None, None);
        self.look(cx);
        self.read(cx);
        cx.notify();
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        let on = self.findings.on;
        let answers = cx.background_spawn(async move {
            let version = review::version();
            let tool = (on && version.is_ok()).then(Tool::read);
            (version, tool)
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let (version, tool) = answers.await;
            let _ = this.update(cx, |this, cx| {
                (this.version, this.tool, this.looking) = (Some(version), tool, None);
                cx.notify();
            });
        }));
    }

    fn chosen(&self, cx: &Context<Self>) -> Option<(ProjectId, PathBuf)> {
        let projects = &self.model.read(cx).projects;
        let same = projects.iter().find(|project| Some(project.id) == self.project);
        same.or(projects.first()).map(|project| (project.id, project.repo.clone()))
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some((id, folder)) = self.chosen(cx).filter(|_| self.findings.on) else {
            (self.rules, self.reading) = (None, None);
            return;
        };
        if self.project.replace(id) != Some(id) {
            self.rules = None;
        }
        let rules = cx.background_spawn(async move { Rules::read(&folder) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let rules = rules.await;
            let _ = this.update(cx, |this, cx| {
                (this.rules, this.reading) = (Some(rules), None);
                cx.notify();
            });
        }));
    }

    fn choose(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        if self.changing.is_none() && self.project != Some(id) {
            (self.project, self.rules) = (Some(id), None);
            (self.refused, self.removing) = (None, None);
            self.read(cx);
            cx.notify();
        }
    }

    fn write(
        &mut self,
        write: impl FnOnce(PathBuf) -> Result<(), Snag> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some((_, folder)) = self.chosen(cx).filter(|_| self.changing.is_none()) else {
            return;
        };
        (self.reading, self.refused, self.removing) = (None, None, None);
        let done = cx.background_spawn(async move {
            let written = write(folder.clone());
            (written, Rules::read(&folder))
        });
        self.changing = Some(cx.spawn(async move |this, cx| {
            let (written, rules) = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.refused, this.rules, this.changing) = (written.err(), Some(rules), None);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        self.write(move |folder| Rules::change(&folder, &change), cx);
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        if self.downloading.is_some() {
            return;
        }
        self.undelivered = None;
        let done = cx.background_spawn(async { (Tool::download(), Tool::read()) });
        self.downloading = Some(cx.spawn(async move |this, cx| {
            let (downloaded, tool) = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.undelivered, this.tool) = (downloaded.err(), Some(tool));
                this.downloading = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn set(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        change(&mut settings);
        self.findings = Findings::of(&settings);
        if let Err(e) = settings.save() {
            act(&self.model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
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
            Some(Err(trouble)) => trouble.to_string(),
        }
    }

    pub fn card(&self, cx: &mut Context<Self>) -> Div {
        let color = if self.findings.on { COLOR_ACCENT_CERENKOV } else { COLOR_TEXT_MUTED };
        let icon = glyph("dome", 20., color).into_any_element();
        let title = line(icon, "Stardome", self.version());
        let set_up = button("set-up", t!(stardome.configure), Look::Soft, true)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowStardome), cx));
        lines(vec![title.child(self.use_it(cx)).child(set_up)])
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

    fn betterleaks(&self, tool: &Tool, cx: &mut Context<Self>) -> Div {
        let busy = self.downloading.is_some();
        let detail = match &tool.detail {
            _ if busy => t!(stardome.downloading_note).to_owned(),
            _ if tool.ready => t!(stardome.ready, version = tool.version),
            Some(detail) => capital(detail),
            None => t!(stardome.not_ready).to_owned(),
        };
        let color = if tool.ready { COLOR_SEMANTIC_VERIFIED } else { COLOR_SEMANTIC_CHECKPOINT };
        let row = line(dot(color).into_any_element(), "Betterleaks", detail);
        let size = tool.download.filter(|_| !tool.ready);
        let row = row.children(size.map(|size| {
            let label = match busy {
                true => t!(stardome.downloading).to_owned(),
                false => t!(stardome.download, size = megabytes(size)),
            };
            button("download", label, Look::Soft, !busy)
                .on_click(cx.listener(|this, _, _, cx| this.download(cx)))
        }));
        let failed = self
            .undelivered
            .as_ref()
            .filter(|_| !tool.ready)
            .map(|snag| div().p_3().child(warning(snag.to_string())));
        lines(std::iter::once(row).chain(failed).collect())
    }

    fn projects(&self, cx: &mut Context<Self>) -> Div {
        let projects = &self.model.read(cx).projects;
        let projects: Vec<_> = projects.iter().map(|p| (p.id, p.name.clone())).collect();
        wide().gap_1().py_2().px_2().children(projects.into_iter().enumerate().map(
            |(ix, (id, name))| {
                tab(("project", ix), "", self.project == Some(id))
                    .aria_label(name.clone())
                    .child(div().max_w(px(NAME)).truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(id, cx)))
            },
        ))
    }

    fn standing(rules: &Rules) -> Div {
        let (color, text) = match &rules.base {
            None => (COLOR_SEMANTIC_CHECKPOINT, t!(stardome.no_base).to_owned()),
            Some(base) if !rules.applied => {
                (COLOR_SEMANTIC_CHECKPOINT, t!(stardome.pending, base = base))
            }
            Some(_) if !rules.exists => (COLOR_TEXT_MUTED, t!(stardome.defaults).to_owned()),
            Some(base) => (COLOR_SEMANTIC_VERIFIED, t!(stardome.applied, base = base)),
        };
        let exceptions = match rules.exceptions.len() {
            0 => None,
            1 => Some(t!(stardome.one_exception, file = rules.file)),
            n => Some(t!(stardome.exceptions, n = n, file = rules.file)),
        };
        div().px_4().py_3().flex().items_center().gap_3().child(dot(color).flex_none()).child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(SMALL)
                .child(text)
                .children(exceptions.map(|text| muted().child(text))),
        )
    }

    fn profiles(&self, rules: &Rules, can: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let row = |profile: Profile| {
            let (name, note) = title_of(profile);
            let on = rules.profile == profile;
            let label = if on { t!(stardome.chosen) } else { t!(stardome.choose) };
            let choose = tab(("profile", profile as usize), label, on)
                .when(!can, |b| b.opacity(0.45).cursor_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can && !on {
                        this.change(Change::Profile(profile), cx);
                    }
                }));
            wide().child(words(name, note)).child(choose)
        };
        Profile::ALL.map(row).into()
    }

    fn options(
        &self,
        id: impl Fn(usize) -> (SharedString, usize),
        options: Vec<(&'static str, bool, Change)>,
        can: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex_none().flex().gap_1().children(options.into_iter().enumerate().map(
            |(ix, (label, on, change))| {
                tab(id(ix), label, on).when(!can, |b| b.opacity(0.45).cursor_default()).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if can && !on {
                            this.change(change.clone(), cx);
                        }
                    }),
                )
            },
        ))
    }

    fn module(&self, module: &Module, can: bool, cx: &mut Context<Self>) -> Div {
        let Module { name, title, about, action, own } = module;
        let each = [Action::Block, Action::Warn, Action::Off].map(|one| {
            let on = *own && *action == one;
            (label_of(one), on, Change::Module(name.clone(), Some(one)))
        });
        let usual = (t!(stardome.by_profile), !own, Change::Module(name.clone(), None));
        let options = std::iter::once(usual).chain(each).collect();
        let id = SharedString::from(name.clone());
        wide().child(words(title.clone(), about.clone())).child(self.options(
            move |ix| (id.clone(), ix),
            options,
            can,
            cx,
        ))
    }

    fn rules(&self, cx: &mut Context<Self>) -> Div {
        let mut all = vec![self.projects(cx)];
        let refused = self.refused.as_ref().map(|snag| div().p_3().child(fault(&snag.to_string())));
        match &self.rules {
            None => all.push(plain(t!(stardome.reading))),
            Some(Err(snag)) => all.push(div().p_3().child(fault(&snag.to_string()))),
            Some(Ok(rules)) => {
                let broken = mistakes(&rules.file, &rules.mistakes);
                let can = broken.is_none() && self.changing.is_none();
                let faulty = broken.is_some();
                all.extend(refused);
                all.push(broken.unwrap_or_else(|| Self::standing(rules)));
                if !faulty {
                    all.extend(self.profiles(rules, can, cx));
                    all.extend(rules.modules.iter().map(|module| self.module(module, can, cx)));
                    let ignored = [Action::Warn, Action::Block].map(|one| {
                        (label_of(one), rules.ignored_settings == one, Change::Ignored(one))
                    });
                    let options =
                        self.options(|ix| ("ignored".into(), ix), ignored.into(), can, cx);
                    let row = wide().child(words(t!(stardome.ignored), t!(stardome.ignored_note)));
                    all.push(row.child(options));
                }
            }
        }
        lines(all)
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
                    this.write(move |folder| Rules::restore(&folder, &finding, &path), cx);
                })),
        )
    }

    fn dismissals(&self, rules: &Rules, cx: &mut Context<Self>) -> Div {
        let dismissals = &rules.dismissals;
        if let Some(mistakes) = mistakes(&dismissals.file, &dismissals.mistakes) {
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

    fn body(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = section(t!(stardome.shown), t!(stardome.shown_note), self.shown(cx));
        if !self.findings.on {
            return vec![];
        }
        let tool = match (&self.version, &self.tool) {
            (Some(Ok(_)), Some(tool)) => tool,
            _ => return vec![shown],
        };
        let tool = match tool {
            Err(snag) => return vec![div().child(warning(snag.to_string())), shown],
            Ok(tool) => tool,
        };
        let rules = match self.project {
            Some(_) => self.rules(cx),
            None => lines(vec![plain(t!(stardome.no_projects))]),
        };
        let dismissals = self.rules.as_ref().and_then(|rules| rules.as_ref().ok());
        let dismissals = dismissals.map(|rules| {
            let body = self.dismissals(rules, cx);
            section(t!(stardome.dismissals), t!(stardome.dismissals_note), body)
        });
        let tool = self.betterleaks(tool, cx);
        let mut all = vec![
            shown,
            section(t!(stardome.tools), t!(stardome.tools_note), tool),
            section(t!(stardome.rules), t!(stardome.rules_note), rules),
        ];
        all.extend(dismissals);
        all
    }
}

impl Render for StardomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        div().id("stardome").size_full().overflow_y_scroll().child(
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
                .children(self.body(cx)),
        )
    }
}
