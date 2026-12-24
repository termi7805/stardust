//! Sesión con un agente: conversación, pasos y cambios. Prueba de concepto.

use std::{ops::Range, rc::Rc, time::Duration};

use async_channel::{Receiver, Sender};
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, FollowMode, FontWeight, HighlightStyle,
    ListAlignment, ListState, StyledText, Window, actions, div, list, prelude::*, px, uniform_list,
};

use super::{input::TextInput, widgets::*};
use crate::{
    diff::{DiffText, LineKind},
    theme::*,
};

actions!(session, [Send]);

const DIFF_W: f32 = 520.;
const REPAINT: Duration = Duration::from_millis(50);

/// Lo que la vista pide a la sesión.
pub enum Ask {
    Message(String),
    Interrupt,
}

/// Lo que la sesión cuenta a la vista.
pub enum Tell {
    Model(String),
    Text(String),
    Step { id: String, tool: String, detail: String },
    StepEnded { id: String, failed: bool },
    TurnEnded { cost_usd: f64, error: Option<String> },
    Diff { files: usize, text: String },
    Closed(Option<String>),
}

struct Step {
    id: String,
    tool: String,
    detail: String,
    /// `None` mientras corre.
    failed: Option<bool>,
}

enum Item {
    Person(String),
    Agent(String),
    /// Pasos seguidos, juntos en un solo bloque.
    Steps(Vec<Step>),
    Problem(String),
    /// La persona ha parado el turno.
    Stopped,
}

pub struct SessionView {
    title: String,
    place: String,
    model: String,
    cost: f64,
    busy: bool,
    stopping: bool,
    closed: bool,
    items: Vec<Item>,
    list: ListState,
    input: Entity<TextInput>,
    diff: Option<(usize, Rc<DiffText>)>,
    ask: Sender<Ask>,
}

impl SessionView {
    pub fn new(
        place: String,
        ask: Sender<Ask>,
        tell: Receiver<Tell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new("Escribe a Claude…", 3, cx));
        window.focus(&gpui::Focusable::focus_handle(input.read(cx), cx), cx);
        cx.spawn(async move |this, cx| {
            while let Ok(first) = tell.recv().await {
                let more = this.update(cx, |this, cx| {
                    this.receive(first);
                    // Los trozos de texto llegan a ráfagas: se pintan juntos.
                    (0..256).map_while(|_| tell.try_recv().ok()).for_each(|t| this.receive(t));
                    cx.notify();
                });
                if more.is_err() {
                    break;
                }
                // Veinte veces por segundo se lee igual de fluido y cuesta mucho menos.
                cx.background_executor().timer(REPAINT).await;
            }
        })
        .detach();
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            title: "Nueva sesión".into(),
            place,
            model: String::new(),
            cost: 0.,
            busy: false,
            stopping: false,
            closed: false,
            items: vec![],
            list,
            input,
            diff: None,
            ask,
        }
    }

    fn push(&mut self, item: Item) {
        self.items.push(item);
        let n = self.items.len();
        self.list.splice(n - 1..n - 1, 1);
    }

    /// El último elemento ha cambiado de alto.
    fn grown(&mut self) {
        let n = self.items.len();
        self.list.remeasure_items(n - 1..n);
    }

    fn receive(&mut self, tell: Tell) {
        match tell {
            Tell::Model(model) => self.model = model,
            Tell::Text(text) => match self.items.last_mut() {
                Some(Item::Agent(all)) => {
                    all.push_str(&text);
                    self.grown();
                }
                _ if text.trim().is_empty() => {}
                _ => self.push(Item::Agent(text)),
            },
            Tell::Step { id, tool, detail } => {
                let step = Step { id, tool, detail, failed: None };
                match self.items.last_mut() {
                    Some(Item::Steps(steps)) => {
                        steps.push(step);
                        self.grown();
                    }
                    _ => self.push(Item::Steps(vec![step])),
                }
            }
            Tell::StepEnded { id, failed } => {
                let steps = self.items.iter_mut().rev().filter_map(|i| match i {
                    Item::Steps(steps) => Some(steps),
                    _ => None,
                });
                if let Some(step) = steps.flatten().find(|s| s.id == id) {
                    step.failed = Some(failed);
                }
            }
            Tell::TurnEnded { cost_usd, error } => {
                self.busy = false;
                self.cost = self.cost.max(cost_usd);
                self.stop_steps();
                // Al parar, el agente termina el turno con un error que no lo es.
                match error {
                    Some(_) if self.stopping => self.push(Item::Stopped),
                    Some(error) => self.push(Item::Problem(error)),
                    None => {}
                }
                self.stopping = false;
            }
            Tell::Diff { files, text } => {
                let mut diff = DiffText::parse(&text);
                diff.wrap(((DIFF_W - 70.) / 7.3) as usize);
                self.diff = (files > 0).then(|| (files, Rc::new(diff)));
            }
            Tell::Closed(reason) => {
                (self.busy, self.closed) = (false, true);
                self.stop_steps();
                self.push(Item::Problem(
                    reason.unwrap_or_else(|| "La sesión ha terminado.".into()),
                ));
            }
        }
    }

    fn stop_steps(&mut self) {
        for item in &mut self.items {
            if let Item::Steps(steps) = item {
                steps.iter_mut().filter(|s| s.failed.is_none()).for_each(|s| s.failed = Some(true));
            }
        }
    }

    /// Tras pulsar un botón se sigue escribiendo sin volver a pinchar en el campo.
    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        if text.is_empty() || self.busy || self.closed {
            return;
        }
        if self.items.is_empty() {
            self.title = crate::text::clean(text.lines().next().unwrap_or_default(), 60);
        }
        if self.ask.try_send(Ask::Message(text.clone())).is_ok() {
            self.input.update(cx, |input, cx| input.set_text("", cx));
            self.push(Item::Person(crate::text::clean_block(&text, 64 * 1024)));
            self.busy = true;
        }
        cx.notify();
    }

    fn item(&self, ix: usize) -> AnyElement {
        let row = div().w_full().flex().justify_center().px_6().py_2();
        let body = div().w_full().max_w(px(760.)).flex().flex_col().gap_2();
        let body = match &self.items[ix] {
            Item::Person(text) => body.items_end().child(
                div()
                    .max_w(px(600.))
                    .px_3p5()
                    .py_2()
                    .rounded(px(RADIUS_NODE_CARD))
                    .bg(COLOR_SURFACE_ELEVATED)
                    .child(text.clone()),
            ),
            Item::Agent(text) => body.children(markdown(text)),
            Item::Steps(steps) => body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pl_3()
                    .border_l_1()
                    .border_color(COLOR_BORDER_STRONG)
                    .children(steps.iter().map(|step| {
                        let color = match step.failed {
                            None => COLOR_SEMANTIC_RUNNING,
                            Some(false) => COLOR_SEMANTIC_VERIFIED,
                            Some(true) => COLOR_SEMANTIC_FAULT,
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(dot(color))
                            .child(div().flex_none().child(verb(&step.tool).to_owned()))
                            .child(
                                muted()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono())
                                    .child(step.detail.clone()),
                            )
                    })),
            ),
            Item::Stopped => body.child(muted().child("Has parado aquí.")),
            Item::Problem(text) => {
                body.child(boxed(fade(COLOR_SEMANTIC_FAULT, 0.5)).child(text.clone()))
            }
        };
        row.child(body).into_any_element()
    }

    fn changes(&self) -> Option<impl IntoElement + use<>> {
        let (files, diff) = self.diff.clone()?;
        let title = if files == 1 { "1 archivo".into() } else { format!("{files} archivos") };
        let rows = uniform_list("diff", diff.len(), move |range: Range<usize>, _, _| {
            range.map(|ix| diff_row(&diff, ix)).collect()
        });
        Some(
            div()
                .w(px(DIFF_W))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(COLOR_BORDER_SUBTLE)
                .child(
                    div()
                        .h(px(40.))
                        .flex_none()
                        .px_4()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Cambios"))
                        .child(muted().child(title)),
                )
                .child(div().flex_1().min_h_0().child(rows.size_full())),
        )
    }
}

/// Qué está haciendo, dicho para una persona.
fn verb(tool: &str) -> &str {
    match tool {
        "Read" => "Lee",
        "Edit" | "MultiEdit" => "Edita",
        "Write" => "Escribe",
        "Bash" => "Ejecuta",
        "Grep" | "Glob" => "Busca",
        "WebFetch" | "WebSearch" => "Consulta",
        other => other,
    }
}

fn diff_row(diff: &DiffText, ix: usize) -> Div {
    let line = diff.row(ix);
    let (color, background) = match line.kind {
        LineKind::Added => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_VERIFIED, 0.13)),
        LineKind::Removed => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_FAULT, 0.15)),
        LineKind::Warning => (COLOR_SEMANTIC_FAULT, fade(COLOR_SEMANTIC_FAULT, 0.12)),
        LineKind::File => (COLOR_TEXT_PRIMARY, COLOR_SURFACE_ELEVATED),
        LineKind::Hunk => (COLOR_ACCENT_CERENKOV, COLOR_SURFACE_PANEL),
        LineKind::Context | LineKind::Meta => (COLOR_TEXT_MUTED, COLOR_SURFACE_VOID),
    };
    let number = line.number.map(|n| n.to_string()).unwrap_or_default();
    div()
        .h(ROW)
        .w_full()
        .flex()
        .font_family(mono())
        .whitespace_nowrap()
        .text_color(color)
        .bg(background)
        .child(
            div()
                .w(px(40.))
                .flex_none()
                .pr_2()
                .text_right()
                .text_color(COLOR_SYNTAX_COMMENT)
                .child(number),
        )
        .child(line.text.to_owned())
}

/// Lo justo de Markdown: títulos, listas, bloques de código, negrita y código en línea.
fn markdown(text: &str) -> Vec<Div> {
    let mut blocks = vec![];
    let mut code: Option<String> = None;
    let fence = |code: String| {
        boxed(COLOR_BORDER_SUBTLE)
            .bg(COLOR_SURFACE_PANEL)
            .font_family(mono())
            .child(code.trim_end().to_owned())
    };
    for line in text.trim().lines() {
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(done) => blocks.push(fence(done)),
                None => code = Some(String::new()),
            }
        } else if let Some(code) = &mut code {
            code.push_str(line);
            code.push('\n');
        } else if let Some(title) = line.trim_start_matches('#').strip_prefix(' ')
            && line.starts_with('#')
        {
            let title =
                div().font_weight(FontWeight::SEMIBOLD).text_size(TITLE).child(inline(title));
            blocks.push(title);
        } else if let Some(item) =
            line.trim_start().strip_prefix("- ").or(line.trim_start().strip_prefix("* "))
        {
            let depth = (line.len() - line.trim_start().len()) as f32;
            let bullet = div().flex_none().text_color(COLOR_SYNTAX_COMMENT).child("•");
            let item = div().flex_1().min_w_0().child(inline(item));
            blocks.push(div().pl(px(4. + depth * 6.)).flex().gap_2().child(bullet).child(item));
        } else if !line.trim().is_empty() {
            blocks.push(div().child(inline(line)));
        }
    }
    // Un bloque sin cerrar es que aún se está escribiendo.
    blocks.extend(code.map(fence));
    blocks
}

fn inline(line: &str) -> StyledText {
    let mut out = String::new();
    let mut styles: Vec<(Range<usize>, HighlightStyle)> = vec![];
    let mut rest = line;
    while let Some(at) = rest.find(['`', '*']) {
        let mark = if rest[at..].starts_with("**") { "**" } else { &rest[at..at + 1] };
        let after = &rest[at + mark.len()..];
        let end = if mark == "*" { None } else { after.find(mark).filter(|e| *e > 0) };
        let Some(end) = end else {
            out.push_str(&rest[..at + mark.len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..at]);
        let start = out.len();
        out.push_str(&after[..end]);
        let style = if mark == "`" {
            HighlightStyle {
                color: Some(COLOR_ACCENT_CERENKOV.into()),
                background_color: Some(COLOR_SURFACE_ELEVATED.into()),
                ..Default::default()
            }
        } else {
            HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() }
        };
        styles.push((start..out.len(), style));
        rest = &after[end + mark.len()..];
    }
    out.push_str(rest);
    StyledText::new(out).with_highlights(styles)
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let rows =
            list(self.list.clone(), move |ix, _: &mut Window, cx: &mut App| this.read(cx).item(ix));
        let state = if self.closed {
            ("Cerrada", COLOR_TEXT_MUTED)
        } else if self.busy {
            ("Trabajando", COLOR_SEMANTIC_RUNNING)
        } else {
            ("Te toca", COLOR_SEMANTIC_VERIFIED)
        };
        let model = Some(self.model.clone()).filter(|m| !m.is_empty());
        let agent = model.map_or("Claude Code".into(), |m| format!("Claude Code · {m}"));
        let header = div()
            .h(px(52.))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(COLOR_BORDER_SUBTLE)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .child(muted().flex_none().child(self.place.clone()))
            .child(div().flex_1())
            .child(muted().flex_none().child(agent))
            .when(self.cost > 0., |d| {
                d.child(muted().flex_none().child(format!("${:.2}", self.cost)))
            })
            .child(badge(state.0, state.1));
        let action = if self.busy {
            button("stop", "Parar", Look::Outline, !self.stopping).on_click(cx.listener(
                |this, _, window, cx| {
                    this.stopping = this.ask.try_send(Ask::Interrupt).is_ok();
                    this.focus_input(window, cx);
                },
            ))
        } else {
            button("send", "Enviar", Look::Solid(COLOR_ACCENT_CERENKOV), !self.closed).on_click(
                cx.listener(|this, _, window, cx| {
                    this.send(cx);
                    this.focus_input(window, cx);
                }),
            )
        };
        let composer = div()
            .key_context("Composer")
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(cx)))
            .flex_none()
            .w_full()
            .flex()
            .justify_center()
            .px_6()
            .pb_5()
            .pt_2()
            .child(
                div()
                    .w_full()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.input.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(COLOR_SYNTAX_COMMENT)
                                    .child("Intro envía · Mayús Intro, línea nueva"),
                            )
                            .child(action),
                    ),
            );
        let empty = self.items.is_empty();
        let conversation = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .when(!empty, |d| d.child(rows.size_full()))
                    .when(empty, |d| {
                        d.child(placeholder("¿Qué quieres hacer?").text_size(px(22.)))
                    }),
            )
            .child(composer);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(COLOR_SURFACE_VOID)
            .text_color(COLOR_TEXT_PRIMARY)
            .text_size(TITLE)
            .line_height(px(20.))
            .font_family(sans())
            .child(header)
            .child(div().flex_1().min_h_0().flex().child(conversation).children(self.changes()))
    }
}
