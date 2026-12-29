use std::sync::OnceLock;

use gpui::{App, Pixels, Rems, Rgba, SharedString};
use stardust_core::{
    Attention, AttentionKind, EventKind, Job, JobStatus, Node, NodeStatus, Role, ToolCall,
};
use stardust_texts::t;

use crate::model::{rejected, stopped};
pub use crate::scale::{code_px, px, units};

#[allow(dead_code)]
mod tokens {
    use gpui::Rgba;

    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}
pub use tokens::*;

pub const REM: f32 = 16.;
pub const LINE_PX: f32 = 20.;
pub const SMALL: Rems = Rems(TYPOGRAPHY_MIN_SIZE_PX / REM);
pub const TEXT: Rems = Rems(TYPOGRAPHY_BASE_SIZE_PX / REM);
pub const TITLE: Rems = Rems(TYPOGRAPHY_TITLE_SIZE_PX / REM);
pub const HEADLINE: Rems = Rems(TYPOGRAPHY_HEADLINE_SIZE_PX / REM);
pub const LINE: Rems = Rems(LINE_PX / REM);

pub fn code_small() -> Pixels {
    code_px(TYPOGRAPHY_MIN_SIZE_PX)
}

pub fn code_text() -> Pixels {
    code_px(TYPOGRAPHY_BASE_SIZE_PX)
}

pub fn code_row() -> Pixels {
    code_px(LINE_PX)
}

static SANS: OnceLock<SharedString> = OnceLock::new();
static MONO: OnceLock<SharedString> = OnceLock::new();

pub fn init(cx: &App) {
    let installed = cx.text_system().all_font_names();
    let pick = |families: &str, fallback: &str| -> SharedString {
        families
            .split(',')
            .map(|f| f.trim().trim_matches('"'))
            .chain([fallback])
            .find(|f| installed.iter().any(|i| i == f))
            .unwrap_or(fallback)
            .to_owned()
            .into()
    };
    SANS.get_or_init(|| pick(TYPOGRAPHY_SANS, "DejaVu Sans"));
    MONO.get_or_init(|| pick(TYPOGRAPHY_MONO, "DejaVu Sans Mono"));
}

pub fn sans() -> SharedString {
    SANS.get().cloned().unwrap_or_default()
}

pub fn mono() -> SharedString {
    MONO.get().cloned().unwrap_or_default()
}

pub fn fade(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: color.a * alpha, ..color }
}

pub fn mix(under: Rgba, over: Rgba, part: f32) -> Rgba {
    let blend = |a: f32, b: f32| a + (b - a) * part;
    let [r, g, b] = [(under.r, over.r), (under.g, over.g), (under.b, over.b)];
    Rgba { r: blend(r.0, r.1), g: blend(g.0, g.1), b: blend(b.0, b.1), a: under.a }
}

pub fn node_color(node: &Node) -> Rgba {
    match node.status {
        NodeStatus::Queued => COLOR_SEMANTIC_QUEUED,
        NodeStatus::Running => COLOR_SEMANTIC_RUNNING,
        NodeStatus::Checkpoint => COLOR_SEMANTIC_CHECKPOINT,
        NodeStatus::Verified if node.skipped => COLOR_TEXT_MUTED,
        NodeStatus::Verified if node.is_unresolved() => COLOR_SEMANTIC_CHECKPOINT,
        NodeStatus::Verified => COLOR_SEMANTIC_VERIFIED,
        NodeStatus::Failed if !node.questions.is_empty() => COLOR_SEMANTIC_CHECKPOINT,
        NodeStatus::Failed if stopped(node) => COLOR_TEXT_MUTED,
        NodeStatus::Failed => COLOR_SEMANTIC_FAULT,
    }
}

pub fn node_label(node: &Node) -> &'static str {
    match node.status {
        NodeStatus::Queued => t!(phase.queued),
        NodeStatus::Running => t!(phase.running),
        NodeStatus::Checkpoint => t!(phase.checkpoint),
        NodeStatus::Verified if node.skipped => t!(phase.skipped),
        NodeStatus::Verified if node.is_unresolved() => t!(phase.unresolved),
        NodeStatus::Verified => t!(phase.verified),
        NodeStatus::Failed if !node.questions.is_empty() => t!(phase.asks),
        NodeStatus::Failed if rejected(node) => t!(phase.rejected),
        NodeStatus::Failed if stopped(node) => t!(phase.stopped),
        NodeStatus::Failed => t!(phase.failed),
    }
}

pub fn job_color(wf: &Job) -> Rgba {
    if let Some(attention) = wf.attention() {
        return attention_look(wf, &attention).1;
    }
    match wf.status() {
        JobStatus::Queued => COLOR_SEMANTIC_QUEUED,
        JobStatus::Running => COLOR_SEMANTIC_RUNNING,
        JobStatus::Checkpoint => COLOR_SEMANTIC_CHECKPOINT,
        JobStatus::Fault => COLOR_SEMANTIC_FAULT,
        JobStatus::Completed => COLOR_SEMANTIC_VERIFIED,
    }
}

pub fn attention_look(wf: &Job, attention: &Attention) -> (&'static str, Rgba) {
    match attention.kind {
        _ if wf.node(&attention.node).is_ok_and(stopped) => (t!(job.stopped), COLOR_TEXT_MUTED),
        AttentionKind::Decide => (t!(job.decide), COLOR_SEMANTIC_CHECKPOINT),
        AttentionKind::Review => (t!(job.review), COLOR_SEMANTIC_CHECKPOINT),
        AttentionKind::Repair => (t!(job.repair), COLOR_SEMANTIC_FAULT),
    }
}

pub fn step_color(call: &ToolCall) -> Rgba {
    match call.failed() {
        _ if call.stopped() => COLOR_TEXT_MUTED,
        None => COLOR_SEMANTIC_RUNNING,
        Some(false) => COLOR_SEMANTIC_VERIFIED,
        Some(true) => COLOR_SEMANTIC_FAULT,
    }
}

pub fn event_style(kind: EventKind) -> (&'static str, Rgba) {
    match kind {
        EventKind::Spawn => (t!(event.spawn), COLOR_ACCENT_STARLIGHT),
        EventKind::Started => (t!(event.started), COLOR_SEMANTIC_RUNNING),
        EventKind::Tool => (t!(event.tool), COLOR_SEMANTIC_RUNNING),
        EventKind::Handoff => (t!(event.handoff), COLOR_SYNTAX_KEYWORD),
        EventKind::Gate => (t!(event.gate), COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Merged => (t!(event.merged), COLOR_SEMANTIC_VERIFIED),
        EventKind::Fault => (t!(event.fault), COLOR_SEMANTIC_FAULT),
        EventKind::Retry => (t!(event.retry), COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Directive => (t!(event.directive), COLOR_SYNTAX_KEYWORD),
        EventKind::Cancelled => (t!(event.cancelled), COLOR_TEXT_MUTED),
        EventKind::System => (t!(event.system), COLOR_TEXT_MUTED),
    }
}

pub fn node_icon(node: &Node) -> &'static str {
    if node.spec.kind.is_security() { "dome" } else { role_icon(node.spec.role) }
}

pub fn role_icon(role: Role) -> &'static str {
    match role {
        Role::Planner => "planner",
        Role::Backend => "backend",
        Role::Frontend => "frontend",
        Role::Schema => "schema",
        Role::Verifier => "verifier",
        Role::Gate => "gate",
    }
}
