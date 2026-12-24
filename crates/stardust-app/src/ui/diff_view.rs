//! Diff del nodo seleccionado y, si es un gate pendiente, la decisión de aprobarlo.
//!
//! Es el único sitio desde el que se aprueba: así siempre hay un diff delante.

use std::ops::Range;

use gpui::{
    Context, Div, Entity, FontWeight, ScrollStrategy, UniformListScrollHandle, Window, div, font,
    prelude::*, px, uniform_list,
};
use stardust_core::{Delivery, NodeKind};

use super::{act, input::TextInput, phases::*, shell::center_width, watch, widgets::*};
use crate::{
    diff::LineKind,
    model::{Approval, Changes, DiffState, Model, NodeKey},
    text::short_commit,
    theme::*,
};

const GUTTER: f32 = 56.;
const MAX_WARNINGS: usize = 6;

pub struct DiffView {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
    /// Gate que se está rechazando, con el motivo a medio escribir.
    rejecting: Option<NodeKey>,
    reason: Entity<TextInput>,
}

impl DiffView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let mask = Changes::DIFF | Changes::VIEW | Changes::STATUS | Changes::WORKFLOWS;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                if this.rejecting.is_some() && this.rejecting != model.read(cx).selected {
                    this.rejecting = None;
                    this.reason.update(cx, |input, cx| input.set_text("", cx));
                }
            }
        })
        .detach();
        let reason = cx.new(|cx| TextInput::new("Qué hay que corregir…", 2, cx));
        Self { model, scroll: UniformListScrollHandle::new(), rejecting: None, reason }
    }

    fn reload(&self, label: &'static str) -> impl IntoElement + use<> {
        let model = self.model.clone();
        button("reload", label, Look::Soft, true)
            .on_click(move |_, _, cx| act(&model, cx, Model::open_diff))
    }

    /// Mensaje centrado con un botón para volver a pedir el diff.
    fn retry(&self, message: String, label: &'static str) -> Div {
        div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(COLOR_TEXT_MUTED)
            .child(message)
            .child(self.reload(label))
    }

    /// Barra de decisión de un gate pendiente.
    fn gate(&self, cx: &mut Context<Self>) -> Option<Div> {
        let model = self.model.read(cx);
        let approval = model.approval();
        let (wf, node) = model.selection()?;
        if approval == Approval::None {
            return None;
        }
        let delivery = wf.delivers_on_approve(&node.spec.id).then_some(wf.spec.delivery);
        let branch = &wf.spec.base_branch;
        let repo = wf.spec.repo.display();
        let commit = node.commit.as_deref().map_or("—", short_commit);
        let effect = match delivery {
            Some(Delivery::Merge) => {
                format!("Se fusionará en la rama «{branch}» de {repo}.")
            }
            Some(Delivery::PullRequest) => format!(
                "Se subirá una rama a GitHub y se abrirá un PR en borrador contra «{branch}»."
            ),
            None => "El job continuará con la fase siguiente; todavía no se entrega nada.".into(),
        };
        let hint = match &approval {
            Approval::NeedsDiff => {
                Some("Hay que cargar los cambios de este commit para poder aprobarlo.")
            }
            Approval::Offline => Some("Sin conexión: no se puede aprobar."),
            Approval::Sent => Some("Aprobación enviada; esperando a stardustd…"),
            _ => None,
        };
        let ready = matches!(approval, Approval::Ready { .. });
        let label = match (&approval, delivery) {
            (Approval::Sent, _) => "Aprobando…".to_owned(),
            (_, Some(Delivery::Merge)) => {
                format!("Aprobar y fusionar en {}", ellipsis(branch, 28))
            }
            (_, Some(Delivery::PullRequest)) => "Aprobar y abrir PR en borrador".to_owned(),
            (_, None) => "Aprobar y continuar".to_owned(),
        };
        let key = (wf.id, node.spec.id.clone());
        let can_reject = model.online() && approval != Approval::Sent;
        let rejecting = self.rejecting.as_ref() == Some(&key);
        let toggle = |to: Option<NodeKey>| {
            let this = cx.entity();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |this, cx| {
                    this.rejecting = to.clone();
                    cx.notify();
                })
            }
        };
        let (open, close) = (toggle(can_reject.then(|| key.clone())), toggle(None));
        let warnings = model.diff.as_ref().map_or(vec![], |d| match &d.state {
            DiffState::Ready { text, .. } => text.borrow().warnings.clone(),
            _ => vec![],
        });
        let truncated = model.diff.as_ref().and_then(|d| match d.state {
            DiffState::Ready { truncated: true, .. } => Some(d.accept_truncated),
            _ => None,
        });
        let (approve, accept) = (self.model.clone(), self.model.clone());
        let color = COLOR_SEMANTIC_CHECKPOINT;
        Some(
            div()
                .flex_none()
                .mx_4()
                .mb_3()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .rounded(px(RADIUS_NODE_CARD))
                .bg(fade(color, 0.08))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .gap_1p5()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Vas a aprobar el commit")
                                        .child(
                                            div()
                                                .font_family(mono())
                                                .text_color(color)
                                                .child(commit.to_owned()),
                                        ),
                                )
                                .child(effect)
                                .children(
                                    hint.map(|h| div().text_color(COLOR_TEXT_MUTED).child(h)),
                                ),
                        )
                        .when(!rejecting, |d| {
                            d.child(
                                button("reject", "Rechazar…", Look::Soft, can_reject)
                                    .on_click(open),
                            )
                        })
                        // Mientras se escribe el motivo de un rechazo no hay nada que aprobar.
                        .when(!rejecting, |d| {
                            d.child(button("approve", label, Look::Solid(color), ready).on_click(
                                move |ev, _, cx| {
                                    // El segundo clic de un doble clic no decide nada.
                                    if ev.click_count() == 1 {
                                        act(&approve, cx, Model::approve);
                                    }
                                },
                            ))
                        }),
                )
                .when(rejecting, |d| {
                    let send = cx.listener(move |this, _, _, cx| {
                        let reason = this.reason.read(cx).text().trim().to_owned();
                        if reason.is_empty() || !can_reject {
                            return;
                        }
                        act(&this.model, cx, |m| m.reject(key.clone(), reason));
                        this.rejecting = None;
                        this.reason.update(cx, |input, cx| input.set_text("", cx));
                        cx.notify();
                    });
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(self.reason.clone()))
                            .child(button("keep", "Volver", Look::Ghost, true).on_click(close))
                            .child(
                                button("send", "Rechazar", Look::Soft, can_reject)
                                    .text_color(COLOR_SEMANTIC_FAULT)
                                    .on_click(send),
                            ),
                    )
                })
                .when(!warnings.is_empty(), |d| {
                    let hidden = warnings.len().saturating_sub(MAX_WARNINGS);
                    d.child(
                        div()
                            .text_color(COLOR_SEMANTIC_FAULT)
                            .child("⚠ Hay cambios que no se ven leyendo las líneas:")
                            .children(
                                warnings
                                    .into_iter()
                                    .take(MAX_WARNINGS)
                                    .map(|w| div().font_family(mono()).truncate().child(w)),
                            )
                            .when(hidden > 0, |d| {
                                d.child(format!("…y {hidden} más, marcados en la lista."))
                            }),
                    )
                })
                .when_some(truncated, |d, accepted| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().flex_1().min_w_0().text_color(COLOR_SEMANTIC_FAULT).child(
                                "Los cambios no caben enteros: aquí no se ve todo lo que se \
                                         aprobaría. Revisa el commit completo con git.",
                            ))
                            .child(
                                button("accept", "Lo he revisado completo", Look::Soft, true)
                                    .aria_label(if accepted {
                                        "Lo he revisado completo: marcado"
                                    } else {
                                        "Lo he revisado completo: sin marcar"
                                    })
                                    .child(match accepted {
                                        true => glyph("check", 15., COLOR_SEMANTIC_VERIFIED),
                                        false => glyph("queued", 15., COLOR_TEXT_MUTED),
                                    })
                                    .on_click(move |_, _, cx| {
                                        act(&accept, cx, |m| m.accept_truncated(!accepted))
                                    }),
                            ),
                    )
                }),
        )
    }
}

fn ellipsis(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &s[..cut]),
        None => s.to_owned(),
    }
}

fn line_look(kind: LineKind) -> (gpui::Rgba, gpui::Rgba) {
    let none = fade(COLOR_SURFACE_VOID, 0.);
    match kind {
        LineKind::File => (COLOR_TEXT_PRIMARY, COLOR_SURFACE_ELEVATED),
        LineKind::Meta => (COLOR_SYNTAX_COMMENT, none),
        LineKind::Warning => (COLOR_SEMANTIC_FAULT, fade(COLOR_SEMANTIC_FAULT, 0.1)),
        LineKind::Hunk => (COLOR_SYNTAX_KEYWORD, veil(0.03)),
        LineKind::Added => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_VERIFIED, 0.13)),
        LineKind::Removed => (COLOR_TEXT_PRIMARY, fade(COLOR_SEMANTIC_FAULT, 0.15)),
        LineKind::Context => (COLOR_TEXT_MUTED, none),
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gate = self.gate(cx);
        let model = self.model.read(cx);
        let Some((wf, node)) = model.selection() else {
            return placeholder("Elige una fase para ver sus cambios.").into_any_element();
        };
        let scope = match node.spec.kind {
            NodeKind::Gate if wf.delivered.is_some() => "Todo lo que se entregó",
            NodeKind::Gate => "Todo lo que se entregaría",
            _ => "Lo que ha cambiado esta fase",
        };
        let stat = diff_stat(node);
        let files = node.diff.files;
        let body = match model.diff.as_ref().map(|d| &d.state) {
            None => placeholder("Esta fase aún no ha entregado cambios."),
            Some(DiffState::Loading) => placeholder("Cargando los cambios…"),
            Some(DiffState::Failed(e)) => {
                self.retry(format!("No se han podido leer los cambios: {e}"), "Reintentar")
            }
            Some(DiffState::Outdated) => self.retry(
                "El trabajo ha cambiado: lo que viste ya no vale para aprobar.".into(),
                "Cargar los cambios actuales",
            ),
            Some(DiffState::Ready { text, truncated }) => {
                let font_id = window.text_system().resolve_font(&font(mono()));
                let char_w = window.text_system().ch_advance(font_id, SMALL).unwrap_or(px(8.));
                let room = center_width(window) - GUTTER - 30.;
                text.borrow_mut().wrap((room / f32::from(char_w)) as usize);
                let (rows, truncated, text) = (text.borrow().len(), *truncated, text.clone());
                if rows == 0 {
                    placeholder("Sin cambios respecto a la base.")
                } else {
                    let list = uniform_list(
                        "diff",
                        rows + truncated as usize,
                        move |range: Range<usize>, _, _| {
                            let text = text.borrow();
                            range
                                .map(|ix| {
                                    if ix >= text.len() {
                                        return row(
                                            None,
                                            "… aquí faltan cambios …",
                                            LineKind::Hunk,
                                        );
                                    }
                                    let line = text.row(ix);
                                    row(line.number, line.text, line.kind)
                                })
                                .collect()
                        },
                    );
                    div().size_full().child(list.track_scroll(&self.scroll).size_full())
                }
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(36.))
                    .flex_none()
                    .px_5()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(div().text_color(COLOR_TEXT_MUTED).child(scope))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .font_family(mono())
                            .text_size(SMALL)
                            .text_color(COLOR_TEXT_MUTED)
                            .child(if files == 1 {
                                "1 archivo".into()
                            } else {
                                format!("{files} archivos")
                            })
                            .child(stat),
                    ),
            )
            .children(gate)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    // Que una línea teñida no tape las esquinas de la hoja.
                    .pb_3()
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(body),
            )
            .into_any_element()
    }
}

fn row(number: Option<u32>, text: &str, kind: LineKind) -> Div {
    let (color, background) = line_look(kind);
    div()
        .h(ROW)
        .w_full()
        .flex()
        .whitespace_nowrap()
        .bg(background)
        .text_color(color)
        .child(
            div()
                .w(px(GUTTER))
                .flex_none()
                .pr_3()
                .text_right()
                .text_color(COLOR_SYNTAX_COMMENT)
                .children(number.map(|n| n.to_string())),
        )
        .child(text.to_owned())
}
