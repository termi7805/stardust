//! Las fases de un job, en el orden en que se recorren, y los textos que lo resumen.

use gpui::{Div, FontWeight, Stateful, div, prelude::*, px};
use stardust_core::{Delivery, Engine, Node, NodeKind, NodeStatus, Workflow};

use super::widgets::*;
use crate::{model::stopped, text, theme::*};

/// Una raya por fase, sin nombres.
pub fn strip(wf: &Workflow) -> Div {
    div().flex().gap_1().children(
        wf.nodes.iter().map(|n| div().h(px(4.)).flex_1().rounded_full().bg(node_color(n))),
    )
}

/// Marca del estado: que no dependa solo del color.
pub fn mark(node: &Node) -> impl IntoElement + use<> {
    let name = match node.status {
        NodeStatus::Queued => "queued",
        NodeStatus::Running => "running",
        NodeStatus::Checkpoint => "question",
        NodeStatus::Verified => "check",
        NodeStatus::Failed if !node.questions.is_empty() => "question",
        NodeStatus::Failed if stopped(node) => "stop",
        NodeStatus::Failed => "close",
    };
    glyph(name, 15., node_color(node))
}

/// Fase con nombre, para elegirla.
pub fn phase(ix: usize, node: &Node, selected: bool) -> Stateful<Div> {
    let queued = node.status == NodeStatus::Queued;
    div()
        .id(("phase", ix))
        .tab_index(0)
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .flex_1()
        .min_w(px(112.))
        .h(px(34.))
        .px_2p5()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(RADIUS_PANEL_CONTROL))
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(veil(if selected { 0.1 } else { 0.03 }))
        .when(!selected, |d| d.hover(|s| s.bg(veil(0.07))))
        .cursor_pointer()
        .child(mark(node))
        .child(
            div()
                .min_w_0()
                .truncate()
                .when(queued, |d| d.text_color(COLOR_TEXT_MUTED))
                .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                .child(node.spec.name.clone()),
        )
}

/// Qué está haciendo o hizo por última vez el nodo.
pub fn activity(node: &Node) -> String {
    if let (NodeStatus::Failed, Some(error)) = (node.status, &node.error) {
        return first_line(error);
    }
    if let Some(step) = node.steps.last() {
        return format!("{} · {}", step.tool, step.detail);
    }
    match &node.spec.kind {
        NodeKind::Command { run, .. } => format!("$ {}", first_line(run)),
        NodeKind::Agent { engine, .. } => engine_label(engine),
        NodeKind::Gate => "Tu decisión".into(),
    }
}

pub fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().to_owned()
}

pub fn engine_label(engine: &Engine) -> String {
    match &engine.model {
        Some(model) => format!("{} · {model}", engine.backend.label()),
        None => engine.backend.label().to_owned(),
    }
}

/// Los motores del job, sin repetir: `Claude Code (opus, sonnet) + Codex`.
pub fn engines(wf: &Workflow) -> String {
    let mut found: Vec<(&str, Vec<&str>)> = vec![];
    for node in &wf.nodes {
        let engine = match &node.spec.kind {
            NodeKind::Agent { engine, .. } => engine,
            NodeKind::Command { fix: Some(fix), .. } => &fix.engine,
            _ => continue,
        };
        let label = engine.backend.label();
        let ix = found.iter().position(|(l, _)| *l == label).unwrap_or_else(|| {
            found.push((label, vec![]));
            found.len() - 1
        });
        if let Some(model) = engine.model.as_deref()
            && !found[ix].1.contains(&model)
        {
            found[ix].1.push(model);
        }
    }
    let label = |(name, models): &(&str, Vec<&str>)| match models[..] {
        [] => (*name).to_owned(),
        _ => format!("{name} ({})", models.join(", ")),
    };
    found.iter().map(label).collect::<Vec<_>>().join(" + ")
}

/// `repo → rama`.
pub fn target(wf: &Workflow) -> String {
    let repo = wf.spec.repo.file_name().map_or("/".into(), |n| n.to_string_lossy());
    format!("{repo} → {}", wf.spec.base_branch)
}

/// Lo que pasa al aprobar el último gate, en futuro.
pub fn delivery(wf: &Workflow) -> String {
    let branch = &wf.spec.base_branch;
    match wf.spec.delivery {
        Delivery::Merge => format!("se fusionará en {branch}"),
        Delivery::PullRequest => format!("se abrirá un PR en borrador contra {branch}"),
    }
}

pub fn cost(wf: &Workflow) -> String {
    format!("${:.2}", wf.cost_usd())
}

/// Tiempo desde la primera fase iniciada hasta la última terminada, o hasta ahora.
pub fn elapsed(wf: &Workflow) -> String {
    let Some(start) = wf.nodes.iter().filter_map(|n| n.started_at).min() else {
        return "—".into();
    };
    let running = wf.nodes.iter().any(|n| n.status == NodeStatus::Running);
    let last = wf.nodes.iter().filter_map(|n| n.ended_at).max();
    let end = if running { text::now_ms() } else { last.unwrap_or(start) };
    text::duration(end.saturating_sub(start))
}

pub fn node_elapsed(node: &Node) -> String {
    let Some(start) = node.started_at else { return "—".into() };
    let end = match node.status {
        NodeStatus::Running => text::now_ms(),
        _ => node.ended_at.unwrap_or(start),
    };
    text::duration(end.saturating_sub(start))
}

/// `+a −b` en sus colores, o nada si no hay cambios.
pub fn diff_stat(node: &Node) -> Div {
    let diff = node.diff;
    div().flex().gap_1().when(diff.files > 0, |d| {
        d.child(div().text_color(COLOR_SEMANTIC_VERIFIED).child(format!("+{}", diff.added)))
            .child(div().text_color(COLOR_SEMANTIC_FAULT).child(format!("−{}", diff.removed)))
    })
}
