use std::{path::PathBuf, time::Duration};

use gpui::{Context, Div, Entity, EventEmitter, Focusable, Task, Window, div, prelude::*};
use stardust_core::Level;
use stardust_texts::t;

use super::{field, named};
use crate::{
    own::{self, Matches, Rule, Tried, When, parts},
    review::level_label,
    rules::Snag,
    theme::*,
    ui::{input::Changed, input::Hint, input::TextInput, widgets::*},
};

const SETTLED: Duration = Duration::from_millis(400);
const MOST_ROWS: usize = 6;
const MOST_NAMED: usize = 3;

type Lines = Vec<Entity<TextInput>>;

pub struct Edited;

pub struct RuleForm {
    folder: PathBuf,
    rule: Rule,
    is_pattern: bool,
    message: Entity<TextInput>,
    what: Entity<TextInput>,
    places: Entity<TextInput>,
    fix: Entity<TextInput>,
    bad: Lines,
    good: Lines,
    tried: Option<Result<Tried, Snag>>,
    sent: [Vec<usize>; 2],
    waiting: Option<Task<()>>,
    trying: Option<Task<()>>,
    again: bool,
}

impl EventEmitter<Edited> for RuleForm {}

fn texts(all: &Lines, cx: &Context<RuleForm>) -> (Vec<usize>, Vec<String>) {
    let all = all.iter().enumerate().map(|(ix, one)| (ix, one.read(cx).text().to_owned()));
    all.filter(|(_, text)| !text.trim().is_empty()).unzip()
}

impl RuleForm {
    pub fn new(folder: PathBuf, rule: Rule, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = Self::input(|| t!(own.message_hint), &rule.message, cx);
        window.focus(&message.focus_handle(cx), cx);
        let examples = |all: &[String], cx: &mut Context<Self>| -> Lines {
            let none = [String::new()];
            let all = if all.is_empty() { &none[..] } else { all };
            all.iter().map(|text| Self::input(|| t!(own.example_hint), text, cx)).collect()
        };
        let mut form = Self {
            folder,
            is_pattern: rule.pattern.is_some(),
            what: Self::input(|| t!(own.what_hint), rule.what(), cx),
            places: Self::input(|| t!(own.places_hint), &rule.places.join(", "), cx),
            fix: Self::input(|| t!(own.fix_hint), rule.fix.as_deref().unwrap_or_default(), cx),
            bad: examples(&rule.bad, cx),
            good: examples(&rule.good, cx),
            message,
            rule,
            tried: None,
            sent: [vec![], vec![]],
            waiting: None,
            trying: None,
            again: false,
        };
        form.attempt(cx);
        form
    }

    fn input(hint: Hint, text: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let rows = text.lines().count().clamp(1, MOST_ROWS);
        let input = cx.new(|cx| TextInput::new(hint, rows, cx));
        input.update(cx, |input, cx| input.set_text(text.to_owned(), cx));
        cx.subscribe(&input, |this, _, _: &Changed, cx| this.edited(cx)).detach();
        input
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        cx.emit(Edited);
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLED).await;
            let _ = this.update(cx, Self::attempt);
        }));
        cx.notify();
    }

    fn attempt(&mut self, cx: &mut Context<Self>) {
        if self.trying.is_some() {
            self.again = true;
            return;
        }
        let rule = self.written(cx);
        if rule.what().is_empty() {
            self.tried = None;
            cx.notify();
            return;
        }
        let sent = [texts(&self.bad, cx).0, texts(&self.good, cx).0];
        let folder = self.folder.clone();
        let tried = cx.background_spawn(async move { own::attempt(&folder, &rule.given()) });
        self.trying = Some(cx.spawn(async move |this, cx| {
            let tried = tried.await;
            let _ = this.update(cx, |this, cx| {
                (this.tried, this.trying, this.sent) = (Some(tried), None, sent);
                if std::mem::take(&mut this.again) {
                    this.attempt(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn written(&self, cx: &Context<Self>) -> Rule {
        let read = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        let (what, fix) = (read(&self.what), read(&self.fix));
        let (text, pattern) = if self.is_pattern { (None, Some(what)) } else { (Some(what), None) };
        Rule {
            text,
            pattern,
            message: read(&self.message).trim().to_owned(),
            places: parts(&read(&self.places)),
            fix: Some(fix.trim().to_owned()).filter(|fix| !fix.is_empty()),
            bad: texts(&self.bad, cx).1,
            good: texts(&self.good, cx).1,
            ..self.rule.clone()
        }
    }

    pub fn is_ready(&self, cx: &Context<Self>) -> bool {
        let filled = |input: &Entity<TextInput>| !input.read(cx).text().trim().is_empty();
        filled(&self.message) && !self.what.read(cx).text().is_empty()
    }

    fn pick(&mut self, change: impl FnOnce(&mut Self), cx: &mut Context<Self>) {
        change(self);
        self.edited(cx);
    }

    fn options<T: Copy + PartialEq + 'static>(
        id: &'static str,
        options: &[(T, &'static str)],
        now: T,
        pick: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex().flex_wrap().gap_1().children(options.iter().enumerate().map(
            |(ix, (value, label))| {
                let value = *value;
                tab((id, ix), *label, now == value).aria_selected(now == value).on_click(
                    cx.listener(move |this, _, _, cx| this.pick(|this| pick(this, value), cx)),
                )
            },
        ))
    }

    fn outcome(&self, which: usize, ix: usize) -> Option<bool> {
        let Some(Ok(Tried { trial: Some(trial), .. })) = &self.tried else { return None };
        let told = if which == 0 { &trial.bad } else { &trial.good };
        let at = self.sent[which].iter().position(|sent| *sent == ix)?;
        told.get(at).copied()
    }

    fn examples(&self, which: usize, cx: &mut Context<Self>) -> Div {
        let all = if which == 0 { &self.bad } else { &self.good };
        let lines = all.iter().enumerate().map(|(ix, input)| {
            let warns = self.outcome(which, ix);
            let told = warns.map(|warns| {
                let right = warns == (which == 0);
                let label = if warns { t!(own.warns) } else { t!(own.is_quiet) };
                let (icon, color) = match right {
                    true => ("check", COLOR_SEMANTIC_VERIFIED),
                    false => ("close", COLOR_SEMANTIC_FAULT),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(SMALL)
                    .text_color(color)
                    .child(glyph(icon, 14., color))
                    .child(label)
            });
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().font_family(mono()).child(input.clone()))
                .child(div().flex_none().w(px(96.)).children(told))
        });
        let more = icon_button(("more", which), "plus", t!(own.one_more), Look::Ghost, true)
            .on_click(cx.listener(move |this, _, window, cx| {
                let input = Self::input(|| t!(own.example_hint), "", cx);
                window.focus(&input.focus_handle(cx), cx);
                if which == 0 {
                    this.bad.push(input)
                } else {
                    this.good.push(input)
                }
                cx.notify();
            }));
        let label = if which == 0 { t!(own.must_warn) } else { t!(own.must_not_warn) };
        let more = div().flex().flex_none().items_start().child(more);
        let list = div().flex_1().min_w_0().flex().flex_col().gap_2().children(lines);
        field(label).child(list).child(more)
    }

    fn told(&self) -> Option<Div> {
        let small = |text: String| muted().text_size(SMALL).child(text);
        Some(match self.tried.as_ref()? {
            Err(snag) => fault(&snag.to_string()),
            Ok(tried) if !tried.mistakes.is_empty() => fault(&tried.mistakes.join("\n")),
            Ok(tried) => match &tried.project {
                Some(Matches::Failed { error }) => small(error.clone()),
                None => small(t!(own.no_time).into()),
                Some(Matches::Found { count, places, complete }) => {
                    let named = places.iter().take(MOST_NAMED).map(|place| match place.line {
                        Some(line) => format!("{}:{line}", place.path),
                        None => place.path.clone(),
                    });
                    let named = named.collect::<Vec<_>>().join(", ");
                    let gone = self.rule.when == When::Removed;
                    let text = match (count, gone) {
                        (0, false) => t!(own.nowhere).to_owned(),
                        (0, true) => t!(own.not_there).to_owned(),
                        (1, false) => t!(own.one_place).to_owned(),
                        (1, true) => t!(own.there_once).to_owned(),
                        (n, false) => t!(own.many_places, n = n),
                        (n, true) => t!(own.there_many, n = n),
                    };
                    let more = count.saturating_sub(MOST_NAMED);
                    let more = (more > 0 && !named.is_empty()).then(|| t!(own.and_more, n = more));
                    let partial = (!complete).then_some(t!(own.not_all));
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(SMALL)
                        .child(muted().child(text))
                        .when(!named.is_empty(), |d| {
                            d.child(div().font_family(mono()).child(named))
                        })
                        .children(more.map(|more| muted().child(more)))
                        .children(partial.map(|text| muted().child(text)))
                }
            },
        })
    }
}

impl Render for RuleForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let when = [
            (When::Added, t!(own.added)),
            (When::Removed, t!(own.removed)),
            (When::Missing, t!(own.missing)),
        ];
        let set = |this: &mut Self, when| this.rule.when = when;
        let when = Self::options("when", &when, self.rule.when, set, cx);
        let kinds = [(false, t!(own.as_is)), (true, t!(own.expression))];
        let set = |this: &mut Self, is_pattern| this.is_pattern = is_pattern;
        let kinds = Self::options("kind", &kinds, self.is_pattern, set, cx).flex_none();
        let levels = [Level::Low, Level::Medium, Level::High].map(|one| (one, level_label(one)));
        let set = |this: &mut Self, level| this.rule.severity = level;
        let levels = Self::options("severity", &levels, self.rule.severity, set, cx);
        let code = |input: &Entity<TextInput>| {
            div().flex_1().min_w_0().font_family(mono()).child(input.clone())
        };
        let note = if self.trying.is_some() { t!(own.trying) } else { t!(own.trial_note) };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(named(t!(own.message), &self.message))
            .child(field(t!(own.when)).child(when))
            .child(field(t!(own.what)).child(code(&self.what)).child(kinds))
            .child(field(t!(own.places)).child(code(&self.places)))
            .child(named(t!(own.fix), &self.fix))
            .child(field(t!(own.severity)).child(levels))
            .child(
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(COLOR_BORDER_SUBTLE)
                    .flex()
                    .justify_between()
                    .gap_3()
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(t!(own.trial)))
                    .child(muted().text_size(SMALL).child(note)),
            )
            .child(self.examples(0, cx))
            .child(self.examples(1, cx))
            .children(self.told())
    }
}
