//! Trabajo: qué necesita a la persona, qué está en marcha y qué ha terminado, por ese orden.

use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Rgba, Stateful, Window, div, prelude::*, px,
};
use stardust_core::{Attention, AttentionKind, Node, NodeStatus, Session, SessionStatus, Workflow};

use super::{
    NewSession, act,
    answer::Answers,
    discard::{discard_button, discard_confirmation},
    phases::*,
    project::session_row,
    watch,
    widgets::*,
};
use crate::{
    model::{Changes, Model, Tab, current, ended_at, github_url, rejected, stopped},
    text::{self, short_commit},
    theme::*,
};

/// Los terminados anteriores siguen a mano con Ctrl K.
const MAX_DONE: usize = 30;

pub struct Work {
    model: Entity<Model>,
    answers: Answers,
}

impl Work {
    pub fn new(model: Entity<Model>, answers: Answers, cx: &mut Context<Self>) -> Self {
        let mask = Changes::WORKFLOWS | Changes::STATUS | Changes::SYSTEM | Changes::CLOCK;
        watch(&model, mask, cx);
        Self { model, answers }
    }

    /// Botón que abre el job por una fase y una pestaña.
    fn open(
        &self,
        id: &'static str,
        label: &'static str,
        look: Look,
        (wf, node): (&Workflow, &Node),
        tab: Tab,
    ) -> Stateful<Div> {
        let (model, key) = (self.model.clone(), (wf.id, node.spec.id.clone()));
        button(id, label, look, true)
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_node(key.clone(), tab)))
    }

    /// `first`: solo lo más urgente lleva el botón relleno.
    fn needs(&self, wf: &Workflow, attention: &Attention, first: bool, cx: &mut App) -> Div {
        let (label, color) = attention_look(wf, attention);
        let key = (wf.id, attention.node.clone());
        let Ok(node) = wf.node(&attention.node) else { return div() };
        let phase = &node.spec.name;
        let look = || if first { Look::Solid(color) } else { Look::Soft };
        let on = (wf, node);
        let detail = |label| self.open("detail", label, Look::Ghost, on, Tab::Summary);
        let (sentence, mut buttons) = match attention.kind {
            AttentionKind::Decide => (
                format!("«{phase}» no puede seguir sin que decidas."),
                vec![detail("Ver el contexto").into_any_element()],
            ),
            AttentionKind::Review => {
                let files = match node.diff.files {
                    1 => "1 archivo cambiado".to_owned(),
                    n => format!("{n} archivos cambiados"),
                };
                let sentence = if wf.delivers_on_approve(&node.spec.id) {
                    format!("Listo, con {files}. Si lo apruebas, {}.", delivery(wf))
                } else {
                    format!("«{phase}» espera tu visto bueno, con {files}.")
                };
                let review = self.open("review", "Revisar los cambios", look(), on, Tab::Changes);
                (sentence, vec![review.into_any_element()])
            }
            AttentionKind::Repair if rejected(node) => (
                "Lo rechazaste. Elige qué fase debe repetirse y con qué instrucción.".to_owned(),
                vec![
                    self.open("detail", "Elegir la fase", look(), on, Tab::Summary)
                        .into_any_element(),
                ],
            ),
            AttentionKind::Repair if stopped(node) => {
                let (model, id) = (self.model.clone(), wf.id);
                let online = model.read(cx).online();
                let look = if first { Look::Solid(COLOR_ACCENT_CERENKOV) } else { Look::Soft };
                let resume =
                    button("resume", "Continuar", look, online).on_click(move |ev, _, cx| {
                        if online && ev.click_count() == 1 {
                            act(&model, cx, |m| m.resume(id))
                        }
                    });
                let sentence =
                    format!("Lo detuviste en «{phase}». Al continuar, esa fase empieza de nuevo.");
                (
                    sentence,
                    vec![detail("Ver el detalle").into_any_element(), resume.into_any_element()],
                )
            }
            AttentionKind::Repair => {
                let (model, key) = (self.model.clone(), key.clone());
                let online = model.read(cx).online();
                let retry =
                    button("retry", "Reintentar", look(), online).on_click(move |ev, _, cx| {
                        if online && ev.click_count() == 1 {
                            act(&model, cx, |m| m.retry(key.clone()))
                        }
                    });
                let sentence = match node.attempt {
                    0 | 1 => format!("«{phase}» ha fallado."),
                    n => format!("«{phase}» ha fallado en el intento {n}."),
                };
                (
                    sentence,
                    vec![detail("Ver el detalle").into_any_element(), retry.into_any_element()],
                )
            }
        };
        let error = match attention.kind {
            AttentionKind::Repair if !stopped(node) => node.error.as_deref().map(first_line),
            _ => None,
        };
        let confirmation = discard_confirmation(&self.model, wf, cx);
        if confirmation.is_some() {
            buttons.clear();
        } else if attention.kind == AttentionKind::Repair {
            buttons.insert(0, discard_button(&self.model, wf, cx));
        }
        let form = self.answers.form(&key, &self.model, cx);
        panel()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(badge(label, color).text_size(SMALL))
                    .child(title(wf))
                    .child(muted().flex_none().child(target(wf)))
                    .child(muted().flex_none().child(text::ago(attention.since))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(sentence).children(error.map(|e| {
                        div()
                            .truncate()
                            .font_family(mono())
                            .text_size(SMALL)
                            .text_color(COLOR_SEMANTIC_FAULT)
                            .child(e)
                    })))
                    .child(
                        div().flex_none().flex().gap_2().children(buttons).children(confirmation),
                    ),
            )
            .children(form)
    }

    fn running(&self, wf: &Workflow) -> Stateful<Div> {
        let now = current(wf);
        let done = wf.nodes.iter().filter(|n| n.status == NodeStatus::Verified).count();
        let doing = match now.status {
            NodeStatus::Queued => "espera su turno".to_owned(),
            _ => activity(now),
        };
        let (model, id) = (self.model.clone(), wf.id);
        panel()
            .id(("running", id.0))
            .tab_index(0)
            .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
            .cursor_pointer()
            .hover(|s| s.bg(COLOR_SURFACE_ELEVATED))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_workflow(id)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(title(wf))
                    .child(muted().flex_none().child(target(wf)))
                    .child(numbers().child(elapsed(wf)).child(cost(wf))),
            )
            .when(now.attempt > 0 || done > 0, |d| d.child(strip(wf)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mark(now))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(now.spec.name.clone()),
                    )
                    .child(muted().flex_1().min_w_0().truncate().child(doing))
                    .child(
                        muted()
                            .flex_none()
                            .child(format!("{done} de {} fases hechas", wf.nodes.len())),
                    ),
            )
    }

    fn done(&self, wf: &Workflow, cx: &App) -> Stateful<Div> {
        let (model, id) = (self.model.clone(), wf.id);
        div()
            .id(("done", id.0))
            .tab_index(0)
            .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
            .h(px(42.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(RADIUS_PANEL_CONTROL))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .hover(|s| s.bg(veil(0.05)))
            .on_click(move |_, _, cx| act(&model, cx, |m| m.open_workflow(id)))
            .child(glyph("check", 16., COLOR_SEMANTIC_VERIFIED))
            .child(title(wf).text_size(TEXT).font_weight(FontWeight::NORMAL))
            .child(muted().flex_none().child(target(wf)))
            .children(delivered(wf, false))
            .child(numbers().child(cost(wf)))
            .child(muted().w(px(96.)).flex_none().text_right().child(text::ago(ended_at(wf))))
            .children(match discard_confirmation(&self.model, wf, cx) {
                Some(confirmation) => vec![confirmation.into_any_element()],
                None => vec![discard_button(&self.model, wf, cx)],
            })
    }

    /// Solo hay sesiones: primero las que esperan a la persona.
    fn sessions(&self, model: &Model) -> Div {
        let block = |name, color, status: fn(&Session) -> bool| {
            let found: Vec<_> = model.sessions.iter().rev().filter(|s| status(s)).collect();
            (!found.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(section(name, found.len(), color))
                    .child(div().children(found.into_iter().map(|s| session_row(&self.model, s))))
            })
        };
        let waiting = |s: &Session| s.status == SessionStatus::Waiting;
        let working = |s: &Session| s.status != SessionStatus::Waiting;
        div()
            .flex()
            .flex_col()
            .gap_8()
            .children(block("Te toca", COLOR_SEMANTIC_CHECKPOINT, waiting))
            .children(block("En marcha", COLOR_SEMANTIC_RUNNING, working))
    }

    /// Sin nada que hacer, que se sepa por qué.
    fn calm(&self, cx: &App) -> Div {
        let model = self.model.read(cx);
        let paused = model.system.is_some_and(|s| !s.running);
        let (name, color, text, detail) = if !model.online() {
            (
                "alert",
                COLOR_SEMANTIC_FAULT,
                "Sin conexión",
                "Puede que algo te necesite y no se vea hasta que vuelva la conexión.",
            )
        } else if paused {
            (
                "pause",
                COLOR_SEMANTIC_CHECKPOINT,
                "Nada te necesita, pero todo está en pausa",
                "No empezará ninguna fase hasta que lo reanudes en la barra superior.",
            )
        } else {
            (
                "check",
                COLOR_SEMANTIC_VERIFIED,
                "Nada te necesita",
                "Aquí aparecerá lo que tengas que decidir, revisar o reparar.",
            )
        };
        div().py_2().flex().items_center().gap_3().child(sign(name, color)).child(
            div()
                .child(div().font_weight(FontWeight::MEDIUM).child(text))
                .child(muted().child(detail)),
        )
    }

    fn first_time(&self) -> Div {
        let step = |name: &'static str, title: &'static str, detail: &'static str| {
            div().flex().items_center().gap_3p5().child(sign(name, COLOR_ACCENT_CERENKOV)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(muted().child(detail)),
            )
        };
        div()
            .mx_auto()
            .mt(px(64.))
            .w(px(560.))
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .child(
                        div()
                            .mb_1p5()
                            .text_size(HEADLINE)
                            .line_height(px(30.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Empieza tu primera sesión"),
                    )
                    .child(muted().child(
                        "Una sesión es una conversación con un agente sobre un repositorio. Trabaja \
                         en una copia aislada: tu rama no cambia hasta que lo apruebas.",
                    )),
            )
            .child(step(
                "edit",
                "Di qué quieres",
                "Con tus palabras, y corrige sobre la marcha.",
            ))
            .child(step(
                "activity",
                "El agente trabaja a la vista",
                "Ves lo que lee, edita y ejecuta, y puedes pararlo cuando quieras.",
            ))
            .child(step(
                "check",
                "Tú decides",
                "Ves todos los cambios antes de fusionarlos o de abrir un PR en borrador.",
            ))
            .child(
                div().flex().child(
                    button(
                        "first",
                        "Empezar una sesión",
                        Look::Solid(COLOR_ACCENT_CERENKOV),
                        true,
                    )
                    .h(px(34.))
                    .px_4()
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSession), cx)),
                ),
            )
    }
}

fn panel() -> Div {
    card().px_4().py_3p5().flex().flex_col().gap_2p5()
}

fn numbers() -> Div {
    muted().flex_none().flex().gap_3().font_family(mono()).text_size(SMALL)
}

fn title(wf: &Workflow) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(TITLE)
        .font_weight(FontWeight::SEMIBOLD)
        .child(wf.spec.name.clone())
}

/// El commit fusionado o el enlace al PR; con `full`, también dónde ha acabado.
pub fn delivered(wf: &Workflow, full: bool) -> Option<AnyElement> {
    let result = wf.delivered.clone()?;
    let branch = &wf.spec.base_branch;
    if github_url(&result) {
        let label = match result.rsplit_once("/pull/") {
            Some((_, number)) if full => format!("PR #{number} abierto contra {branch}"),
            Some((_, number)) => format!("PR #{number}"),
            None => "Abrir en GitHub".to_owned(),
        };
        let open = button(("pr", wf.id.0), label, Look::Soft, true)
            .text_color(COLOR_ACCENT_CERENKOV)
            .child(glyph("link", 14., COLOR_ACCENT_CERENKOV))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&result)
            });
        return Some(open.into_any_element());
    }
    let commit = short_commit(&result).to_owned();
    if full {
        let text = format!("Fusionado en {branch} · {commit}");
        return Some(badge(text, COLOR_SEMANTIC_VERIFIED).text_size(SMALL).into_any_element());
    }
    Some(muted().flex_none().font_family(mono()).text_size(SMALL).child(commit).into_any_element())
}

fn section(name: &'static str, count: usize, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_size(TITLE).font_weight(FontWeight::SEMIBOLD).child(name))
        .child(badge(count.to_string(), color).text_size(SMALL))
}

impl Render for Work {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let page = |content: Div| {
            div()
                .id("work")
                .size_full()
                .overflow_y_scroll()
                .child(content.mx_auto().w_full().max_w(px(1000.)).px_6().py_6())
        };
        if model.workflows.is_empty() {
            let ready = model.online() && model.system.is_some();
            let content = match ready {
                true if model.sessions.is_empty() => self.first_time(),
                true => self.sessions(model),
                false => self.calm(cx),
            };
            return page(content);
        }
        let groups = model.groups();
        let running: Vec<_> = groups.running.iter().map(|w| self.running(w)).collect();
        let total = groups.done.len();
        let hidden = total.saturating_sub(MAX_DONE);
        let done: Vec<_> = groups.done.iter().take(MAX_DONE).map(|w| self.done(w, cx)).collect();
        // Se clona solo esto: los formularios de respuesta necesitan `cx`.
        let needs: Vec<_> = groups.needs.into_iter().map(|(w, a)| (w.clone(), a)).collect();
        let count = needs.len();
        let mut cards = vec![];
        for (ix, (wf, attention)) in needs.iter().enumerate() {
            let card = self.needs(wf, attention, ix == 0, cx);
            cards.push(div().id(("needs", wf.id.0)).child(card));
        }
        let block = || div().flex().flex_col().gap_2p5();
        page(
            div()
                .flex()
                .flex_col()
                .gap_8()
                .child(
                    block()
                        .child(section("Te necesita", count, COLOR_SEMANTIC_CHECKPOINT))
                        .when(count == 0, |d| d.child(self.calm(cx)))
                        .children(cards),
                )
                .when(!running.is_empty(), |d| {
                    let title = section("En marcha", running.len(), COLOR_SEMANTIC_RUNNING);
                    d.child(block().child(title).children(running))
                })
                .when(total > 0, |d| {
                    let title = section("Terminados", total, COLOR_SEMANTIC_VERIFIED);
                    let more = format!("Y {hidden} más: búscalos con Ctrl K.");
                    d.child(
                        block()
                            .child(title)
                            .child(div().children(done))
                            .when(hidden > 0, |d| d.child(muted().px_4().child(more))),
                    )
                }),
        )
    }
}
