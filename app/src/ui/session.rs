//! Una sesión: la conversación, los pasos del agente y sus cambios.

use std::{cell::RefCell, ops::Range};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, Focusable, FollowMode, FontWeight,
    HighlightStyle, ListAlignment, ListState, StyledText, Window, actions, div, font, list,
    prelude::*, px, uniform_list,
};
use stardust_core::{Delivery, Entry, Session, SessionId, SessionStatus};

use super::{act, input::TextInput, shell::center_width, watch, widgets::*};
use crate::{
    diff::{DiffText, LineKind},
    model::{Changes, Model, Shown, github_url},
    theme::*,
};

actions!(session, [Send]);

const DIFF_W: f32 = 520.;
/// Columna de los números de línea.
const GUTTER: f32 = 48.;
pub const TEXT_W: f32 = 760.;

pub struct SessionView {
    model: Entity<Model>,
    list: ListState,
    input: Entity<TextInput>,
    /// Sesión cuya conversación tiene `list`, y cuántas entradas olvidadas y presentes conoce.
    shown: Option<(SessionId, u64, usize)>,
    /// Lo escrito y sin enviar en las demás sesiones.
    drafts: Vec<(SessionId, String)>,
    /// Se ha pedido cerrarla y falta confirmarlo.
    closing: bool,
}

impl SessionView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        watch(&model, Changes::SESSIONS | Changes::TALK | Changes::STATUS, cx);
        let input = cx.new(|cx| TextInput::new("Escribe un mensaje…", 10, cx).bare());
        cx.subscribe_in(&model, window, |this, model, changes, window, cx| {
            if changes.intersects(Changes::TALK) {
                this.sync(&model.clone(), window, cx);
            }
        })
        .detach();
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        Self { model, list, input, shown: None, drafts: vec![], closing: false }
    }

    /// Ajusta la lista a la conversación del modelo.
    fn sync(&mut self, model: &Entity<Model>, window: &mut Window, cx: &mut Context<Self>) {
        let read = model.read(cx);
        let Some(open) = &read.open else { return };
        let id = open.id;
        let now = open.conversation.as_ref().map_or((0, 0), |c| (c.forgotten, c.entries.len()));
        let old = self.shown.replace((id, now.0, now.1));
        match old {
            Some((same, forgotten, len)) if same == id && now.1 > 0 && len > 0 => {
                let gone = ((now.0 - forgotten.min(now.0)) as usize).min(len);
                self.list.splice(0..gone, 0);
                let left = len - gone;
                self.list.splice(left..left, now.1.saturating_sub(left));
                // La última que había puede haber crecido.
                self.list.remeasure_items(left.saturating_sub(1)..now.1);
            }
            _ => {
                self.list.reset(now.1);
                self.list.set_follow_mode(FollowMode::Tail);
            }
        }
        if old.is_none_or(|(shown, ..)| shown != id) {
            if let Some((old, ..)) = old {
                let text = self.input.read(cx).text().to_owned();
                self.drafts.retain(|(id, _)| *id != old);
                self.drafts.push((old, text));
            }
            let draft = self.drafts.iter().position(|(d, _)| *d == id);
            let draft = draft.map(|ix| self.drafts.remove(ix).1).unwrap_or_default();
            self.input.update(cx, |input, cx| input.set_text(draft, cx));
            self.closing = false;
            self.focus_input(window, cx);
        }
        let (unsent, arrived) = model.update(cx, |m, _| {
            let mine = |all: &mut Vec<(SessionId, String)>| {
                all.extract_if(.., |(s, _)| *s == id).map(|(_, text)| text).collect::<Vec<_>>()
            };
            (mine(&mut m.unsent), mine(&mut m.arrived))
        });
        if unsent.is_empty() && arrived.is_empty() {
            return;
        }
        let mut text = self.input.read(cx).text().to_owned();
        if arrived.contains(&text) {
            text.clear();
        }
        // Lo que se haya escrito mientras tanto va detrás.
        let parts = unsent.into_iter().chain([text]).filter(|t| !t.is_empty());
        let text = parts.collect::<Vec<_>>().join("\n\n");
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    /// Tras pulsar un botón se sigue escribiendo sin volver a pinchar en el campo.
    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let model = self.model.read(cx);
        let Some((session, _)) = model.open_one() else { return };
        if text.is_empty() || session.status != SessionStatus::Waiting || !model.online() {
            return;
        }
        let id = session.id;
        if act(&self.model, cx, |m| m.say(id, text)) {
            self.input.update(cx, |input, cx| input.set_text("", cx));
            self.list.scroll_to_end();
        }
    }

    fn header(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        let name = session.repo.file_name().unwrap_or_default().to_string_lossy();
        let mut agent = session.engine.backend.label().to_owned();
        if let Some(model) = session.model.as_ref().or(session.engine.model.as_ref()) {
            agent = format!("{agent} · {model}");
        }
        let (label, color) = session_look(session);
        let id = session.id;
        let unsaved = session.diff.files > 0;
        let close = button("close", "Cerrar", Look::Ghost, true).on_click(cx.listener(
            move |this, _, _, cx| {
                if unsaved {
                    this.closing = true;
                    cx.notify();
                } else {
                    act(&this.model, cx, |m| m.close_session(id));
                }
            },
        ));
        let copy = |id: &'static str, icon, text: String, full: String, done: &'static str| {
            let model = self.model.clone();
            div()
                .id(id)
                .tab_index(0)
                .aria_label(done)
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(RADIUS_BADGE))
                .cursor_pointer()
                .hover(|s| s.text_color(COLOR_TEXT_PRIMARY))
                .focus_visible(|s| s.text_color(COLOR_TEXT_PRIMARY))
                .child(glyph(icon, 13., COLOR_TEXT_MUTED))
                .child(div().min_w_0().truncate().child(text))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                    act(&model, cx, |m| m.inform(done.into()));
                })
        };
        let worktree = session.worktree.display().to_string();
        let git = muted()
            .min_w_0()
            .flex()
            .items_center()
            .gap_3()
            .text_size(SMALL)
            .child(div().flex_none().max_w(px(160.)).truncate().child(name.into_owned()))
            .child(copy(
                "branch",
                "branch",
                format!("{} → {}", session.branch, session.base_branch),
                session.branch.clone(),
                "Rama copiada",
            ))
            .child(copy(
                "worktree",
                "folder",
                short_path(&session.worktree),
                worktree,
                "Ruta del worktree copiada",
            ));
        div()
            .h(px(62.))
            .flex_none()
            .pl_5()
            .pr_3()
            .flex()
            .items_center()
            .gap_3()
            .text_size(TEXT)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_size(TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(session.title.clone()),
                    )
                    .child(git),
            )
            .child(logo(session.engine.backend, 16.))
            .child(muted().ml(px(-6.)).min_w_0().truncate().child(agent))
            .when(session.cost_usd > 0., |d| {
                d.child(muted().flex_none().child(format!("${:.2}", session.cost_usd)))
            })
            .child(badge(label, color).text_size(SMALL))
            .child(close)
    }

    fn confirmation(&self, id: SessionId, cx: &mut Context<Self>) -> Option<Div> {
        self.closing.then(|| {
            div()
                .flex_none()
                .mx_3()
                .mb_2()
                .p_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(fade(COLOR_SEMANTIC_FAULT, 0.1))
                .child(sign("alert", COLOR_SEMANTIC_FAULT))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child("Se perderán los cambios que no hayas entregado."),
                )
                .child(button("keep", "Conservar", Look::Soft, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.closing = false;
                        cx.notify();
                    },
                )))
                .child(
                    button("discard", "Cerrar la sesión", Look::Solid(COLOR_SEMANTIC_FAULT), true)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.closing = false;
                            act(&this.model, cx, |m| m.close_session(id));
                        })),
                )
        })
    }

    fn changes(
        &self,
        session: &Session,
        shown: Option<&Shown>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (commit, diff, truncated) = shown?;
        let title = match session.diff.files {
            1 => "1 archivo".into(),
            n => format!("{n} archivos"),
        };
        let current = session.commit.as_ref() == Some(commit);
        let ready = current
            && !truncated
            && session.status == SessionStatus::Waiting
            && self.model.read(cx).online();
        let deliver = |id, label, look, delivery| {
            button(id, label, look, ready).on_click(cx.listener(
                move |this, ev: &gpui::ClickEvent, _, cx| {
                    if ready && ev.click_count() == 1 {
                        act(&this.model, cx, |m| m.deliver_session(delivery));
                    }
                },
            ))
        };
        let merge = format!("Fusionar en {}", session.base_branch);
        let actions = div()
            .flex_none()
            .p_3()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(deliver("pr", "Abrir pull request".into(), Look::Soft, Delivery::PullRequest))
            .child(deliver("merge", merge, Look::Solid(COLOR_SEMANTIC_VERIFIED), Delivery::Merge));
        let warnings = diff.borrow().warnings.clone();
        // En una ventana estrecha cede sitio a la conversación.
        let width = (center_width(window) * 0.46).min(DIFF_W);
        let font = window.text_system().resolve_font(&font(mono()));
        let char_w = window.text_system().ch_advance(font, SMALL).unwrap_or(px(8.));
        let room = width - GUTTER - 24.;
        diff.borrow_mut().wrap((room / f32::from(char_w)) as usize);
        let (rows, text) = (diff.borrow().len(), diff.clone());
        let rows = uniform_list("diff", rows, move |range: Range<usize>, _, _| {
            range.map(|ix| diff_row(&text, ix)).collect()
        });
        let warn = |text: String| {
            div().px_4().pb_2().text_color(COLOR_SEMANTIC_FAULT).child(text).flex_none()
        };
        Some(
            card()
                .w(px(width))
                .flex_none()
                .mr_3()
                .mb_3()
                .flex()
                .flex_col()
                .text_size(TEXT)
                .child(
                    div()
                        .h(px(44.))
                        .flex_none()
                        .px_4()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Cambios"))
                        .child(muted().child(title)),
                )
                .children(warnings.into_iter().take(4).map(warn))
                .when(*truncated, |d| {
                    d.child(warn(
                        "Son demasiados para verlos enteros: aquí no se pueden entregar.".into(),
                    ))
                })
                .child(div().flex_1().min_h_0().child(rows.size_full()))
                .child(actions),
        )
    }

    fn composer(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        let online = self.model.read(cx).online();
        let id = session.id;
        let action = if session.status == SessionStatus::Working {
            icon_button("stop", "stop", "Parar", Look::Soft, online).on_click(cx.listener(
                move |this, _, window, cx| {
                    act(&this.model, cx, |m| m.interrupt(id));
                    this.focus_input(window, cx);
                },
            ))
        } else {
            let ready = online && session.status == SessionStatus::Waiting;
            icon_button("send", "send", "Enviar", Look::Solid(COLOR_ACCENT_CERENKOV), ready)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send(cx);
                    this.focus_input(window, cx);
                }))
        };
        composer(self.input.clone(), None, action)
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(cx)))
    }
}

/// La caja para escribir, con lo que lleve debajo.
pub fn composer(
    input: Entity<TextInput>,
    under: Option<AnyElement>,
    action: impl IntoElement,
) -> Div {
    let body = card()
        .w_full()
        .max_w(px(TEXT_W))
        .pl_4()
        .pr_2()
        .py_2()
        .flex()
        .rounded(px(RADIUS_MATRIX_CARD))
        .border_color(COLOR_BORDER_STRONG)
        .shadow_md();
    div()
        .key_context("Composer")
        .flex_none()
        .w_full()
        .flex()
        .justify_center()
        .px_6()
        .pb_4()
        .pt_2()
        .child(match under {
            Some(under) => body
                .flex_col()
                .gap_2()
                .pt_3p5()
                .child(input)
                .child(div().flex().items_center().gap_2().child(under).child(action)),
            // Sin nada debajo, el botón va al lado: vacía, la caja ocupa una línea.
            None => body
                .items_end()
                .gap_2()
                .child(div().flex_1().min_w_0().py_1().child(input))
                .child(action),
        })
}

fn entry(entry: &Entry, follows_step: bool, precedes_step: bool) -> AnyElement {
    let body = div().w_full().max_w(px(TEXT_W)).flex().flex_col().gap_2();
    let body = match entry {
        Entry::Person { text } => body.items_end().child(
            div()
                .max_w(px(600.))
                .px_4()
                .py_2p5()
                .rounded(px(RADIUS_MATRIX_CARD))
                .bg(COLOR_SURFACE_ELEVATED)
                .child(text.clone()),
        ),
        Entry::Agent { text } => body.children(markdown(text)),
        Entry::Step { tool, detail, failed, .. } => {
            let (name, color) = match failed {
                None => (tool_icon(tool), COLOR_ACCENT_CERENKOV),
                Some(false) => (tool_icon(tool), COLOR_SYNTAX_COMMENT),
                Some(true) => ("alert", COLOR_SEMANTIC_FAULT),
            };
            // Los pasos seguidos forman una sola tarjeta.
            let round = px(RADIUS_NODE_CARD);
            body.child(
                div()
                    .px_3p5()
                    .py_1()
                    .when(!follows_step, |d| d.pt_2p5().rounded_t(round))
                    .when(!precedes_step, |d| d.pb_2p5().rounded_b(round))
                    .bg(COLOR_SURFACE_PANEL)
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .text_size(TEXT)
                    .child(glyph(name, 15., color))
                    .child(div().flex_none().child(verb(tool).to_owned()))
                    .child(
                        muted()
                            .min_w_0()
                            .truncate()
                            .font_family(mono())
                            .text_size(SMALL)
                            .child(detail.clone()),
                    ),
            )
        }
        Entry::Note { text } => {
            let url = text.rsplit(' ').next().filter(|url| github_url(url)).map(str::to_owned);
            body.child(match url {
                None => muted().child(text.clone()).into_any_element(),
                Some(url) => button("open-pr", text.clone(), Look::Soft, true)
                    .self_start()
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
            })
        }
        Entry::Problem { text } => body.child(fault(text)),
    };
    let row = div().w_full().flex().justify_center().px_6();
    // Los pasos seguidos se leen como un solo bloque.
    row.when(!follows_step, |d| d.pt_2())
        .when(!precedes_step, |d| d.pb_2())
        .child(body)
        .into_any_element()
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

fn tool_icon(tool: &str) -> &'static str {
    match tool {
        "Read" => "file",
        "Edit" | "MultiEdit" | "Write" => "edit",
        "Bash" => "terminal",
        "Grep" | "Glob" => "search",
        "WebFetch" | "WebSearch" => "globe",
        _ => "tool",
    }
}

fn diff_row(diff: &RefCell<DiffText>, ix: usize) -> Div {
    let diff = diff.borrow();
    let line = diff.row(ix);
    let (color, background) = match line.kind {
        LineKind::Added => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_VERIFIED, 0.13)),
        LineKind::Removed => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_FAULT, 0.15)),
        LineKind::Warning => (COLOR_SEMANTIC_FAULT, fade(COLOR_SEMANTIC_FAULT, 0.12)),
        LineKind::File => (COLOR_TEXT_PRIMARY, COLOR_SURFACE_ELEVATED),
        LineKind::Hunk => (COLOR_ACCENT_CERENKOV, fade(COLOR_ACCENT_CERENKOV, 0.06)),
        LineKind::Context | LineKind::Meta => (COLOR_TEXT_MUTED, veil(0.)),
    };
    let number = line.number.map(|n| n.to_string()).unwrap_or_default();
    div()
        .h(ROW)
        .w_full()
        .flex()
        .font_family(mono())
        .text_size(SMALL)
        .whitespace_nowrap()
        .text_color(color)
        .bg(background)
        .child(
            div()
                .w(px(GUTTER))
                .flex_none()
                .pr_3()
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
        boxed()
            .px_4()
            .rounded(px(RADIUS_NODE_CARD))
            .font_family(mono())
            .text_size(TEXT)
            .line_height(LINE)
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
            let title = div()
                .pt_1()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(inline(title));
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let whole = self.model.clone();
        let model = whole.read(cx);
        let Some((session, open)) = model.open_one() else {
            return div().size_full().child(placeholder("Leyendo la sesión…"));
        };
        // `Rc` y copias pequeñas: los botones necesitan `cx`.
        let session = session.clone();
        let diff = open.diff.clone();
        let talk = self.model.clone();
        let rows = list(self.list.clone(), move |ix, _: &mut Window, cx: &mut App| {
            let conversation = talk.read(cx).open.as_ref().and_then(|o| o.conversation.as_ref());
            let entries = conversation.map(|c| &c.entries);
            let get = |ix: usize| entries.and_then(|e| e.get(ix));
            let step = |ix: Option<usize>| matches!(ix.and_then(get), Some(Entry::Step { .. }));
            match get(ix) {
                Some(shown) => {
                    let is_step = step(Some(ix));
                    let (before, after) = (step(ix.checked_sub(1)), step(Some(ix + 1)));
                    entry(shown, is_step && before, is_step && after)
                }
                None => div().into_any_element(),
            }
        });
        let conversation = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(rows.size_full()))
            .child(self.composer(&session, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(TITLE)
            .line_height(px(22.))
            .child(self.header(&session, cx))
            .children(self.confirmation(session.id, cx))
            .child(div().flex_1().min_h_0().flex().child(conversation).children(self.changes(
                &session,
                diff.as_ref(),
                window,
                cx,
            )))
    }
}
