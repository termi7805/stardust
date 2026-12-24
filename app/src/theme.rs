//! Tokens de diseño (generados por `build.rs`) y lo que se deriva de ellos.

use std::sync::OnceLock;

use gpui::{App, Pixels, Rgba, SharedString, px};
use stardust_core::{
    Attention, AttentionKind, EventKind, Node, NodeStatus, Role, StepStatus, Workflow,
    WorkflowStatus,
};

use crate::model::{rejected, stopped};

// No todos los tokens se usan aún.
#[allow(dead_code)]
mod tokens {
    use gpui::Rgba;

    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}
pub use tokens::*;

/// Datos secundarios y texto monoespaciado, que abulta más.
pub const SMALL: Pixels = px(TYPOGRAPHY_MIN_SIZE_PX);
pub const TEXT: Pixels = px(TYPOGRAPHY_BASE_SIZE_PX);
pub const TITLE: Pixels = px(TYPOGRAPHY_TITLE_SIZE_PX);
/// Título de una página.
pub const HEADLINE: Pixels = px(TYPOGRAPHY_HEADLINE_SIZE_PX);
/// Alto de línea del texto.
pub const LINE: Pixels = px(20.);
/// Alto de línea de los listados monoespaciados.
pub const ROW: Pixels = px(20.);

static SANS: OnceLock<SharedString> = OnceLock::new();
static MONO: OnceLock<SharedString> = OnceLock::new();

/// Elige, de cada lista de los tokens, la primera fuente instalada.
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

pub fn node_color(node: &Node) -> Rgba {
    match node.status {
        NodeStatus::Queued => COLOR_SEMANTIC_QUEUED,
        NodeStatus::Running => COLOR_SEMANTIC_RUNNING,
        NodeStatus::Checkpoint => COLOR_SEMANTIC_CHECKPOINT,
        NodeStatus::Verified => COLOR_SEMANTIC_VERIFIED,
        // No ha fallado: está preguntando.
        NodeStatus::Failed if !node.questions.is_empty() => COLOR_ACCENT_CERENKOV,
        NodeStatus::Failed if stopped(node) => COLOR_TEXT_MUTED,
        NodeStatus::Failed => COLOR_SEMANTIC_FAULT,
    }
}

pub fn node_label(node: &Node) -> &'static str {
    match node.status {
        NodeStatus::Queued => "Pendiente",
        NodeStatus::Running => "En marcha",
        NodeStatus::Checkpoint => "Por revisar",
        NodeStatus::Verified => "Hecha",
        NodeStatus::Failed if !node.questions.is_empty() => "Pregunta",
        NodeStatus::Failed if rejected(node) => "Rechazada",
        NodeStatus::Failed if stopped(node) => "Detenida",
        NodeStatus::Failed => "Fallida",
    }
}

/// Si espera a la persona, el color de lo que le pide; si no, el de su estado.
pub fn workflow_color(wf: &Workflow) -> Rgba {
    if let Some(attention) = wf.attention() {
        return attention_look(wf, &attention).1;
    }
    match wf.status() {
        WorkflowStatus::Queued => COLOR_SEMANTIC_QUEUED,
        WorkflowStatus::Running => COLOR_SEMANTIC_RUNNING,
        WorkflowStatus::Checkpoint => COLOR_SEMANTIC_CHECKPOINT,
        WorkflowStatus::Fault => COLOR_SEMANTIC_FAULT,
        WorkflowStatus::Completed => COLOR_SEMANTIC_VERIFIED,
    }
}

/// Qué se pide a la persona y con qué color.
pub fn attention_look(wf: &Workflow, attention: &Attention) -> (&'static str, Rgba) {
    match attention.kind {
        _ if wf.node(&attention.node).is_ok_and(stopped) => ("Detenido", COLOR_TEXT_MUTED),
        AttentionKind::Decide => ("Decidir", COLOR_ACCENT_CERENKOV),
        AttentionKind::Review => ("Revisar", COLOR_SEMANTIC_CHECKPOINT),
        AttentionKind::Repair => ("Reparar", COLOR_SEMANTIC_FAULT),
    }
}

pub fn step_color(status: StepStatus) -> Rgba {
    match status {
        StepStatus::Running => COLOR_SEMANTIC_RUNNING,
        StepStatus::Ok => COLOR_SEMANTIC_VERIFIED,
        StepStatus::Failed => COLOR_SEMANTIC_FAULT,
    }
}

pub fn event_style(kind: EventKind) -> (&'static str, Rgba) {
    match kind {
        EventKind::Spawn => ("Creado", COLOR_ACCENT_STARLIGHT),
        EventKind::Started => ("Inicio", COLOR_SEMANTIC_RUNNING),
        EventKind::Tool => ("Acción", COLOR_SEMANTIC_RUNNING),
        EventKind::Handoff => ("Relevo", COLOR_SYNTAX_KEYWORD),
        EventKind::Gate => ("Revisión", COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Merged => ("Entregado", COLOR_SEMANTIC_VERIFIED),
        EventKind::Fault => ("Fallo", COLOR_SEMANTIC_FAULT),
        EventKind::Retry => ("Reintento", COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Directive => ("Instrucción", COLOR_SYNTAX_KEYWORD),
        EventKind::Cancelled => ("Detenido", COLOR_TEXT_MUTED),
        EventKind::System => ("Sistema", COLOR_TEXT_MUTED),
    }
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
