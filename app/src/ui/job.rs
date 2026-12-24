//! Un job: sus fases y, de la elegida, qué ha hecho, con qué, su log y sus cambios.

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Entity, FontWeight, ScrollHandle,
    StyleRefinement, Window, div, prelude::*, px, relative,
};
use stardust_core::{
    Attention, AttentionKind, Node, NodeKind, NodeStatus, StepStatus, Workflow, WorkflowId,
};

use super::{
    act,
    answer::Answers,
    dag::Dag,
    diff_view::DiffView,
    discard::{discard_button, discard_confirmation},
    input::{Changed, TextInput},
    log_view::LogView,
    phases::*,
    watch,
    widgets::*,
    work::delivered,
};
use crate::{
    model::{Changes, Model, NodeKey, Tab, View, rejected, stopped},
    text::{self, short_commit},
    theme::*,
};

/// Pasos que se pintan; los anteriores solo se cuentan.
const MAX_STEPS: usize = 100;

pub struct JobView {
    model: Entity<Model>,
    answers: Answers,
    diff: Entity<DiffView>,
    log: Entity<LogView>,
    dag: Entity<Dag>,
    scroll: ScrollHandle,
    /// Nodo al que se refiere el borrador: al cambiar se vacía, para no enviar a uno lo que se
    /// escribió para otro.
    shown: Option<NodeKey>,
    directive: Entity<TextInput>,
    confirm_cancel: Option<WorkflowId>,
}

impl JobView {
    pub fn new(model: Entity<Model>, answers: Answers, cx: &mut Context<Self>) -> Self {
        let mask = Changes::WORKFLOWS | Changes::VIEW | Changes::STATUS | Changes::CLOCK;
        watch(&model, mask, cx);
        cx.subscribe(&model, |this, model, changes, cx| {
            if changes.intersects(Changes::VIEW) && model.read(cx).selected != this.shown {
                this.shown = model.read(cx).selected.clone();
                this.confirm_cancel = None;
                this.scroll.set_offset(Default::default());
                this.directive.update(cx, |input, cx| input.set_text("", cx));
            }
        })
        .detach();
        let directive = cx.new(|cx| TextInput::new("Qué debe tener en cuenta…", 3, cx));
        cx.subscribe(&directive, |this, input, _: &Changed, cx| {
            if !input.read(cx).text().is_empty() {
                act(&this.model, cx, Model::hold);
            }
        })
        .detach();
        Self {
            answers,
            diff: cx.new(|cx| DiffView::new(model.clone(), cx)),
            log: cx.new(|cx| LogView::new(model.clone(), cx)),
            dag: cx.new(|cx| Dag::new(model.clone(), cx)),
            scroll: ScrollHandle::new(),
            shown: model.read(cx).selected.clone(),
            directive,
            model,
            confirm_cancel: None,
        }
    }

    /// Lo único que pide el job ahora mismo, o cómo pararlo.
    fn main_action(&self, wf: &Workflow, view: View, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let (online, id) = (model.online(), wf.id);
        let here = |a: &Attention, tab| {
            view == View::Job(tab) && model.selected == Some((id, a.node.clone()))
        };
        let go = |label: &'static str, color, key: NodeKey, tab| {
            let model = self.model.clone();
            button("main", label, Look::Solid(color), true)
                .on_click(move |_, _, cx| act(&model, cx, |m| m.open_node(key.clone(), tab)))
                .into_any_element()
        };
        if let Some(attention) = wf.attention() {
            let key = (id, attention.node.clone());
            let (_, color) = attention_look(wf, &attention);
            return match attention.kind {
                AttentionKind::Decide if here(&attention, Tab::Summary) => None,
                AttentionKind::Decide => Some(go("Responder", color, key, Tab::Summary)),
                // Se aprueba junto al diff: ahí está el botón.
                AttentionKind::Review if here(&attention, Tab::Changes) => None,
                AttentionKind::Review => Some(go("Revisar los cambios", color, key, Tab::Changes)),
                // Repetir solo la aprobación volvería a enseñar lo mismo.
                AttentionKind::Repair if wf.node(&attention.node).is_ok_and(rejected) => {
                    // Al abrir otra fase ya se está eligiendo.
                    let lost =
                        model.selected.as_ref() == Some(&key) && view != View::Job(Tab::Summary);
                    lost.then(|| go("Elegir la fase", color, key, Tab::Summary))
                }
                AttentionKind::Repair if wf.node(&attention.node).is_ok_and(stopped) => {
                    let look = Look::Solid(COLOR_ACCENT_CERENKOV);
                    let resume = button("resume", "Continuar", look, online);
                    let resume =
                        resume.on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                            if online && ev.click_count() == 1 {
                                this.send_directive(cx);
                                act(&this.model, cx, |m| m.resume(id));
                            }
                        }));
                    Some(resume.into_any_element())
                }
                AttentionKind::Repair => {
                    let name = wf.node(&attention.node).map_or("", |n| &n.spec.name);
                    let label = format!("Reintentar «{name}»");
                    Some(self.retry(label, Look::Solid(color), key, online, cx))
                }
            };
        }
        if !wf.nodes.iter().any(|n| n.status == NodeStatus::Running) {
            return None;
        }
        if self.confirm_cancel != Some(id) {
            let cancel = button("cancel", "Detener…", Look::Soft, online).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.confirm_cancel = Some(id);
                    cx.notify();
                },
            ));
            return Some(cancel.into_any_element());
        }
        let keep = cx.listener(|this, _, _, cx| {
            this.confirm_cancel = None;
            cx.notify();
        });
        let stop = cx.listener(move |this, ev: &ClickEvent, _, cx| {
            if ev.click_count() != 1 {
                return;
            }
            this.confirm_cancel = None;
            if online {
                act(&this.model, cx, |m| m.cancel(id));
            }
            cx.notify();
        });
        let confirm = div()
            .flex()
            .items_center()
            .gap_2()
            .child("La fase en marcha se perderá.")
            .child(button("keep", "Seguir", Look::Soft, true).on_click(keep))
            .child(
                button("stop", "Detener el job", Look::Solid(COLOR_SEMANTIC_FAULT), online)
                    .on_click(stop),
            );
        Some(confirm.into_any_element())
    }

    fn retry(
        &self,
        label: String,
        look: Look,
        key: NodeKey,
        online: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        button("retry", label, look, online)
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if online && ev.click_count() == 1 {
                    // Lo escrito es para el intento que empieza ahora, aunque no se guardara.
                    this.send_directive(cx);
                    act(&this.model, cx, |m| m.retry(key.clone()));
                }
            }))
            .into_any_element()
    }

    /// Envía la instrucción escrita para la fase que se ve, si hay alguna.
    fn send_directive(&mut self, cx: &mut Context<Self>) {
        let text = self.directive.read(cx).text().trim().to_owned();
        let Some(key) = self.shown.clone().filter(|_| !text.is_empty()) else { return };
        act(&self.model, cx, |m| m.directive(key, text));
        self.directive.update(cx, |input, cx| input.set_text("", cx));
    }

    fn header(&self, wf: &Workflow, view: View, cx: &mut Context<Self>) -> Div {
        let actions = match discard_confirmation(&self.model, wf, cx) {
            Some(confirmation) => vec![confirmation.into_any_element()],
            None => {
                let action = self.main_action(wf, view, cx);
                let discard = (self.confirm_cancel != Some(wf.id))
                    .then(|| discard_button(&self.model, wf, cx));
                discard.into_iter().chain(action).collect()
            }
        };
        let (back, graph) = (self.model.clone(), self.model.clone());
        let in_graph = view == View::Graph;
        let (label, target_view) = match in_graph {
            true => ("Ver las fases", View::Job(Tab::Summary)),
            false => ("Grafo", View::Graph),
        };
        let engines = engines(wf);
        div()
            .flex_none()
            .px_5()
            .pt_4()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        icon_button("back", "back", "Volver a Trabajo", Look::Ghost, true)
                            .ml(px(-6.))
                            .on_click(move |_, _, cx| act(&back, cx, |m| m.show(View::Work))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(17.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(wf.spec.name.clone()),
                    )
                    .children(delivered(wf, true))
                    .child(
                        button("graph", label, Look::Ghost, true)
                            .on_click(move |_, _, cx| act(&graph, cx, |m| m.show(target_view))),
                    )
                    .children(actions),
            )
            .child(
                muted()
                    .flex()
                    .gap_4()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(target(wf))
                    .when(!engines.is_empty(), |d| d.child(engines))
                    .child(elapsed(wf))
                    .child(cost(wf)),
            )
    }

    fn phases(&self, wf: &Workflow, node: &Node) -> Div {
        div().flex_none().px_5().pt_4().flex().flex_wrap().gap_1p5().children(
            wf.nodes.iter().enumerate().map(|(ix, n)| {
                let (model, key) = (self.model.clone(), (wf.id, n.spec.id.clone()));
                phase(ix, n, n.spec.id == node.spec.id)
                    .on_click(move |_, _, cx| act(&model, cx, |m| m.select(key.clone())))
            }),
        )
    }

    fn tabs(&self, node: &Node, current: Tab) -> Div {
        let item = |id, label: String, target: Tab| {
            let model = self.model.clone();
            tab(id, label, current == target)
                .on_click(move |_, _, cx| act(&model, cx, |m| m.show(View::Job(target))))
        };
        let color = node_color(node);
        let count = |name: &str, n: u64| match n {
            0 => name.to_owned(),
            n => format!("{name} · {n}"),
        };
        div()
            .flex_none()
            .h(px(54.))
            .px_5()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .mr_2()
                    .text_size(TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(node.spec.name.clone()),
            )
            .child(badge(node_label(node), color).text_size(SMALL).mr_4())
            .child(item("tab-summary", "Resumen".into(), Tab::Summary))
            .child(item("tab-activity", count("Actividad", node.steps.len() as u64), Tab::Activity))
            .child(item("tab-log", "Log".into(), Tab::Log))
            .child(item("tab-changes", count("Cambios", node.diff.files.into()), Tab::Changes))
            .child(div().flex_1())
            .when(node.spec.kind != NodeKind::Gate, |d| {
                d.child(muted().flex_none().font_family(mono()).text_size(SMALL).child(
                    match node.attempt {
                        0 | 1 => node_elapsed(node),
                        n => format!("intento {n} · {}", node_elapsed(node)),
                    },
                ))
            })
    }

    fn summary(&self, wf: &Workflow, node: &Node, cx: &mut Context<Self>) -> Div {
        let key = (wf.id, node.spec.id.clone());
        let online = self.model.read(cx).online();
        let form = self.answers.form(&key, &self.model, cx);
        let asking = form.is_some();
        let block = || div().flex().flex_col().gap_1p5();
        let stopped = stopped(node);
        let error = node.error.clone().filter(|_| !asking && !stopped);
        let rejected = rejected(node);
        let running = node.status == NodeStatus::Running;
        let result = if running { "Ahora" } else { "Resultado" };
        let work = match &node.spec.kind {
            NodeKind::Agent { engine, .. } => Some(("Agente", engine_label(engine))),
            NodeKind::Command { run, .. } => Some(("Orden", format!("$ {run}"))),
            NodeKind::Gate => None,
        };
        let fixes = match &node.spec.kind {
            NodeKind::Command { fix: Some(fix), .. } => Some(format!(
                "Si falla, {} lo corrige y se repite, hasta {} veces.",
                engine_label(&fix.engine),
                fix.max_attempts
            )),
            _ => None,
        };
        let empty = match node.status {
            NodeStatus::Queued => "Aún no ha empezado.".to_owned(),
            NodeStatus::Running => activity(node),
            NodeStatus::Checkpoint => "Mira los cambios y decide si se entregan.".to_owned(),
            _ => "No dejó ningún resumen.".to_owned(),
        };
        // Se prueba la transición real sobre una copia: así no se duplican sus reglas. La fase
        // que falla ya tiene el botón en la cabecera.
        let main = wf.attention().is_some_and(|a| a.node == node.spec.id);
        let retry = wf.clone().retry(&node.spec.id).ok().filter(|_| !main).map(|requeued| {
            let label = match requeued.len() - 1 {
                0 => "Repetir esta fase".to_owned(),
                1 => "Repetir esta fase y la siguiente".to_owned(),
                n => format!("Repetir esta fase y las {n} siguientes"),
            };
            self.retry(label, Look::Soft, key.clone(), online, cx)
        });
        let instructions =
            matches!(node.spec.kind, NodeKind::Agent { .. }) && wf.delivered.is_none() && !asking;
        div()
            .max_w(px(860.))
            .px_5()
            .pt_2()
            .pb_6()
            .flex()
            .flex_col()
            .gap_5()
            .children(form.map(|form| {
                card()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(muted().child("Para seguir, el agente necesita que decidas:"))
                    .child(form)
            }))
            .children(error.map(|e| {
                block()
                    .child(heading(if rejected {
                        "Por qué lo rechazaste"
                    } else {
                        "Qué ha fallado"
                    }))
                    .child(
                        boxed()
                            .bg(fade(COLOR_SEMANTIC_FAULT, 0.08))
                            .text_size(SMALL)
                            .font_family(mono())
                            .text_color(COLOR_SEMANTIC_FAULT)
                            .child(e),
                    )
            }))
            .when(stopped, |d| {
                d.child(block().child(heading("La detuviste tú")).child(muted().child(
                    "Lo que llevaba este intento no se conserva. Al continuar, la fase empieza de \
                     nuevo.",
                )))
            })
            .when(rejected, |d| {
                d.child(muted().child(
                    "Para corregirlo, elige la fase que debe cambiar, dale una instrucción y \
                     repítela.",
                ))
            })
            .when(!asking && (node.status != NodeStatus::Failed || !node.summary.is_empty()), |d| {
                d.child(block().child(heading(result)).child(if node.summary.is_empty() {
                    muted().child(empty)
                } else {
                    div().child(node.summary.clone())
                }))
            })
            .children(work.map(|(title, text)| {
                block()
                    .child(heading(title))
                    .child(div().font_family(mono()).text_size(SMALL).child(text))
                    .children(fixes.map(|f| muted().child(f)))
            }))
            .child(self.facts(node, cx))
            .when(instructions, |d| d.child(self.instructions(node, online, cx)))
            .children(retry.map(|r| div().flex().child(r)))
    }

    fn facts(&self, node: &Node, cx: &mut Context<Self>) -> Div {
        let fact = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(muted().child(label))
                .child(div().font_family(mono()).text_size(SMALL).child(value))
        };
        let copy = node.commit.clone().map(|commit| {
            let short = short_commit(&commit).to_owned();
            button("copy", short, Look::Soft, true)
                .h(px(26.))
                .px_2()
                .rounded(px(RADIUS_BADGE))
                .text_size(SMALL)
                .child(glyph("copy", 14., COLOR_TEXT_MUTED))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(commit.clone()));
                    act(&this.model, cx, |m| m.inform("Commit copiado".into()));
                }))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_6()
            .when(node.tokens > 0, |d| {
                d.child(fact("Tokens", text::count(node.tokens).into_any_element()))
                    .child(fact("Coste", format!("${:.2}", node.cost_usd).into_any_element()))
            })
            .when(node.diff.files > 0, |d| {
                d.child(fact("Cambios", diff_stat(node).into_any_element()))
            })
            .children(copy.map(|c| fact("Commit", c.into_any_element())))
    }

    fn instructions(&self, node: &Node, online: bool, cx: &mut Context<Self>) -> Div {
        let send = cx.listener(move |this, _, _, cx| {
            if online {
                this.send_directive(cx);
            }
        });
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(heading("Instrucciones para el siguiente intento"))
            .children(node.directives.iter().map(|d| boxed().child(d.clone())))
            .child(self.directive.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        button("directive", "Guardar instrucción", Look::Soft, online)
                            .on_click(send),
                    )
                    .child(muted().child("No interrumpe el intento en marcha.")),
            )
    }

    /// Cada herramienta con su momento y su duración dentro de la fase.
    fn activity(&self, node: &Node) -> Div {
        if node.steps.is_empty() {
            let text = match node.spec.kind {
                NodeKind::Agent { .. } => "El agente aún no ha usado ninguna herramienta.",
                _ => "Esta fase no usa herramientas: mira su log.",
            };
            return placeholder(text);
        }
        let start = node.started_at.unwrap_or(0);
        let end = node.ended_at.unwrap_or_else(text::now_ms);
        let span = end.saturating_sub(start);
        let hidden = node.steps.len().saturating_sub(MAX_STEPS);
        div()
            .px_5()
            .pt_1()
            .pb_5()
            .flex()
            .flex_col()
            .when(hidden > 0, |d| {
                d.child(muted().child(format!("{hidden} pasos anteriores no se muestran")))
            })
            .children(node.steps.iter().skip(hidden).map(|step| {
                let color = step_color(step.status);
                let took = step.ended_at.unwrap_or(end).saturating_sub(step.started_at);
                let (from, width) = bar(step.started_at.saturating_sub(start), took, span);
                let failed = step.status == StepStatus::Failed;
                div()
                    .h(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .font_family(mono())
                    .text_size(SMALL)
                    .child(div().w(px(120.)).flex_none().truncate().child(step.tool.clone()))
                    .child(muted().flex_1().min_w_0().truncate().child(step.detail.clone()))
                    .child(
                        div()
                            .relative()
                            .w(px(220.))
                            .h(px(5.))
                            .flex_none()
                            .rounded_full()
                            .bg(COLOR_SURFACE_ELEVATED)
                            .child(
                                div()
                                    .absolute()
                                    .left(relative(from))
                                    .w(relative(width))
                                    .h_full()
                                    .rounded_full()
                                    .bg(color),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .flex_none()
                            .text_right()
                            .text_color(if failed { color } else { COLOR_TEXT_MUTED })
                            .child(match failed {
                                true => format!("✕ {}", text::duration(took)),
                                false => text::duration(took),
                            }),
                    )
            }))
    }
}

/// Inicio y ancho, de 0 a 1, de un paso dentro de una fase que dura `span`. Los tiempos vienen de
/// fuera: aunque no cuadren, la barra se ve y no se sale.
fn bar(from: u64, took: u64, span: u64) -> (f32, f32) {
    const LEAST: f32 = 0.02;
    let part = |ms: u64| ms as f32 / span.max(1) as f32;
    let from = part(from).min(1. - LEAST);
    (from, part(took).min(1. - from).max(LEAST))
}

impl Render for JobView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let view = model.view;
        let Some((wf, node)) = model.selection().map(|(w, n)| (w.clone(), n.clone())) else {
            return placeholder("Este job ya no existe.").into_any_element();
        };
        let page = div().size_full().flex().flex_col().child(
            div().child(self.header(&wf, view, cx)).map(|d| match view {
                View::Graph => d.pb_3(),
                _ => d.child(self.phases(&wf, &node)),
            }),
        );
        let fill = || StyleRefinement::default().size_full();
        let scroll = |content: Div| {
            div()
                .id("phase")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(content)
                .into_any_element()
        };
        let tab = match view {
            View::Job(tab) => tab,
            _ => {
                let dag = self.dag.clone().cached(fill());
                return page.child(div().flex_1().min_h_0().child(dag)).into_any_element();
            }
        };
        let content = match tab {
            Tab::Summary => scroll(self.summary(&wf, &node, cx)),
            Tab::Activity => scroll(self.activity(&node)),
            Tab::Log => self.log.clone().cached(fill()).into_any_element(),
            Tab::Changes => self.diff.clone().cached(fill()).into_any_element(),
        };
        page.child(self.tabs(&node, tab))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_stay_inside_whatever_the_times() {
        for (from, took, span) in
            [(0, 10, 10), (99, 1, 100), (100, 0, 100), (500, 9, 0), (u64::MAX, u64::MAX, 7)]
        {
            let (from, width) = bar(from, took, span);
            assert!((0. ..=0.98).contains(&from) && width >= 0.02 && from + width <= 1.001);
        }
    }
}
