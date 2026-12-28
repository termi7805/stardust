use gpui::{Div, FontWeight, Rgba, Stateful, div, prelude::*};
use stardust_core::{
    DeliveryKind, Engine, FixLoop, Job, Node, NodeKind, NodeStatus, Verdict, Warning,
};
use stardust_texts::t;

use super::widgets::*;
use crate::{
    model::stopped,
    review::level_label,
    text::{self, effort_label, explain, first_line, model_label, split_model},
    theme::*,
};

pub fn strip(wf: &Job) -> Div {
    div().flex().gap_1().children(
        wf.nodes.iter().map(|n| div().h(px(4.)).flex_1().rounded_full().bg(node_color(n))),
    )
}

pub const STARDOME: &str = "Stardome";
const MAX_DOTS: usize = 16;

pub fn dots(wf: &Job) -> Div {
    let line = div().h(px(12.)).flex().items_center().text_size(SMALL).line_height(px(12.));
    if wf.nodes.len() <= MAX_DOTS {
        return line.gap_1().children(wf.nodes.iter().map(|n| dot(node_color(n)).size(px(6.))));
    }
    line.gap_2p5().children(tally(wf).into_iter().map(|(color, n)| {
        let count = div().text_color(COLOR_TEXT_MUTED).child(n.to_string());
        div().flex().items_center().gap_1().child(dot(color).size(px(6.))).child(count)
    }))
}

fn tally(wf: &Job) -> Vec<(Rgba, usize)> {
    let mut found: Vec<(Rgba, usize)> = vec![];
    for color in wf.nodes.iter().map(node_color) {
        match found.iter_mut().find(|(known, _)| *known == color) {
            Some((_, n)) => *n += 1,
            None => found.push((color, 1)),
        }
    }
    found
}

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

pub fn phase(ix: usize, node: &Node, selected: bool) -> Stateful<Div> {
    let queued = node.status == NodeStatus::Queued;
    div()
        .id(("phase", ix))
        .tab_index(0)
        .focus_visible(|s| s.border_color(COLOR_ACCENT_CERENKOV))
        .max_w(px(240.))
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
                .child(phase_name(node)),
        )
}

pub fn activity(node: &Node) -> String {
    if node.skipped {
        return t!(job_view.skipped).into();
    }
    if let (NodeStatus::Failed, Some(error)) = (node.status, &node.error) {
        return first_line(&explain(error));
    }
    if let Some(verdict) = &node.verdict {
        return verdict_line(verdict);
    }
    if let Some(step) = node.steps.last() {
        return format!("{} · {}", step.call.tool, step.call.detail);
    }
    match &node.spec.kind {
        NodeKind::Command { run, .. } => format!("$ {}", first_line(run)),
        NodeKind::Agent { engine, .. } => engine_label(engine),
        NodeKind::Security { fix, .. } => security_label(fix),
        NodeKind::Gate => t!(job_view.your_decision).into(),
    }
}

pub fn security_label(fix: &FixLoop) -> String {
    match fix.max_attempts {
        0 => t!(security.reviews).into(),
        n => t!(security.fixes, agent = engine_label(&fix.engine), n = n),
    }
}

fn verdict_line(verdict: &Verdict) -> String {
    match (&verdict.trouble, verdict.count()) {
        (Some(trouble), _) => first_line(&explain(trouble)),
        (None, 0) => t!(security.clean).into(),
        (None, n) => t!(security.pending, n = n).trim_end_matches(':').into(),
    }
}

pub fn pending_lines(verdict: &Verdict) -> Vec<String> {
    let one = |one: &Warning| {
        let line = one.line.map(|line| format!(":{line}")).unwrap_or_default();
        let level = level_label(one.level);
        let level = match one.blocks {
            true => format!("{level}, {}", t!(security.blocks)),
            false => level.to_owned(),
        };
        let name = one.name.as_ref().map(|name| format!("{name}: ")).unwrap_or_default();
        format!("{}{line} · {level} · {name}{}", one.path, one.text)
    };
    let more = (verdict.more > 0).then(|| t!(security.more, n = verdict.more));
    verdict.findings.iter().map(one).chain(more).collect()
}

pub fn money(usd: f64) -> String {
    if usd > 0. && usd < 0.01 { t!(security.cheap).into() } else { t!(security.cost, usd = usd) }
}

pub fn skipped_before(wf: &Job) -> Option<String> {
    let names: Vec<_> = wf.skipped().map(phase_name).collect();
    (!names.is_empty()).then(|| t!(job_view.skipped_before, phases = names.join(", ")))
}

pub fn phase_name(node: &Node) -> String {
    let standard = match (node.spec.id.as_str(), node.spec.name.as_str()) {
        ("context", "Context") | ("contexto", "Contexto") => t!(step.context),
        ("preflight", "Preflight") => t!(step.preflight),
        ("implement", "Implement") | ("implementar", "Implementar") => t!(step.implement),
        ("gate", "Gate") => t!(step.gate),
        ("review", "Review") | ("revision", "Revisión") => t!(step.review),
        ("fixes", "Fixes") | ("ajustes", "Ajustes") => t!(step.fixes),
        ("security", "Security") => t!(step.security),
        ("final-gate", "Final gate") | ("gate-final", "Gate final") => t!(step.final_gate),
        ("approval", "Approval") | ("aprobacion", "Aprobación") => t!(step.approval),
        (_, name) => name,
    };
    standard.to_owned()
}

pub fn engine_label(engine: &Engine) -> String {
    let split = engine.model.as_deref().map(|model| split_model(engine.backend, model));
    let effort = split.and_then(|(_, effort)| effort).or(engine.effort.as_deref());
    let parts = [split.map(|(name, _)| model_label(name)), effort.map(effort_label)];
    let parts = parts.into_iter().flatten();
    std::iter::once(engine.backend.label().to_owned()).chain(parts).collect::<Vec<_>>().join(" · ")
}

pub fn engines(wf: &Job) -> String {
    let mut found: Vec<(&str, Vec<String>)> = vec![];
    for node in &wf.nodes {
        let engine = match &node.spec.kind {
            NodeKind::Agent { engine, .. } => engine,
            kind => match kind.fix().filter(|fix| fix.max_attempts > 0) {
                Some(fix) => &fix.engine,
                None => continue,
            },
        };
        let backend = engine.backend;
        let label = backend.label();
        let ix = found.iter().position(|(l, _)| *l == label).unwrap_or_else(|| {
            found.push((label, vec![]));
            found.len() - 1
        });
        let model = engine.model.as_deref().map(|model| model_label(split_model(backend, model).0));
        if let Some(model) = model
            && !found[ix].1.contains(&model)
        {
            found[ix].1.push(model);
        }
    }
    let label = |(name, models): &(&str, Vec<String>)| match models[..] {
        [] => (*name).to_owned(),
        _ => format!("{name} ({})", models.join(", ")),
    };
    found.iter().map(label).collect::<Vec<_>>().join(" + ")
}

pub fn target(wf: &Job) -> String {
    let repo = wf.spec.repo.file_name().map_or("/".into(), |n| n.to_string_lossy());
    format!("{repo} → {}", wf.spec.base_branch)
}

pub fn delivery(wf: &Job) -> String {
    let branch = &wf.spec.base_branch;
    match wf.spec.delivery {
        DeliveryKind::Merge => t!(job_view.will_merge, branch = branch),
        DeliveryKind::PullRequest => t!(job_view.will_open_pull_request, branch = branch),
    }
}

pub fn elapsed(wf: &Job) -> String {
    let Some(start) = wf.nodes.iter().filter_map(|n| n.started_at).min() else {
        return "—".into();
    };
    let running = wf.nodes.iter().any(|n| n.status == NodeStatus::Running);
    let last = wf.nodes.iter().filter_map(|n| n.ended_at).max();
    let end = if running { text::now_ms() } else { last.unwrap_or(start) };
    text::duration(end.saturating_sub(start))
}

fn last_work(node: &Node) -> Option<u64> {
    node.kept.iter().chain(&node.steps).filter_map(|step| step.call.ended?.at).max()
}

pub fn node_elapsed(node: &Node) -> String {
    let Some(start) = node.started_at else { return "—".into() };
    let end = match node.status {
        NodeStatus::Running => text::now_ms(),
        _ => node.ended_at.or_else(|| last_work(node)).unwrap_or(start),
    };
    text::duration(end.saturating_sub(start))
}

pub fn diff_stat(node: &Node) -> Div {
    let diff = node.diff;
    div().flex().gap_1().when(diff.files > 0, |d| {
        d.child(div().text_color(COLOR_SEMANTIC_VERIFIED).child(format!("+{}", diff.added)))
            .child(div().text_color(COLOR_SEMANTIC_FAULT).child(format!("−{}", diff.removed)))
    })
}

#[test]
fn phases_are_shown_the_same_in_old_and_new_jobs() {
    use stardust_core::{Engines, JobId, JobSpec, Workflow};

    stardust_texts::set_lang(stardust_texts::Lang::Es);
    let old = [
        ("contexto", "Contexto"),
        ("preflight", "Preflight"),
        ("implementar", "Implementar"),
        ("gate", "Gate"),
        ("revision", "Revisión"),
        ("ajustes", "Ajustes"),
        ("gate-final", "Gate final"),
        ("aprobacion", "Aprobación"),
    ];
    let spec = JobSpec {
        name: "x".into(),
        repo: "/r".into(),
        base_branch: "main".into(),
        task: "x".into(),
        delivery: DeliveryKind::Merge,
        workflow: Workflow::standard("a", "b", &Engines::recommended()),
    };
    let mut job = Job::new(JobId(1), spec, 0).unwrap();
    assert_eq!(job.nodes.len(), old.len());
    for (node, (id, name)) in job.nodes.iter_mut().zip(old) {
        let new = phase_name(node);
        (node.spec.id, node.spec.name) = (id.try_into().unwrap(), name.into());
        assert_eq!(phase_name(node), new, "{id}");
    }
    let shown: Vec<_> = job.nodes.iter().map(phase_name).collect();
    assert_eq!(shown, old.map(|(_, name)| name));
}
