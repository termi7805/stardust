//! Tokens de diseño (generados por `build.rs`) y lo que se deriva de ellos.

use std::sync::OnceLock;

use gpui::{App, Pixels, Rgba, SharedString, px};
use stardust_core::{
    AttentionKind, EventKind, Node, NodeKind, NodeStatus, Role, StepStatus, WorkflowStatus,
};

// No todos los tokens se usan aún.
#[allow(dead_code)]
mod tokens {
    use gpui::Rgba;

    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}
pub use tokens::*;

pub const TEXT: Pixels = px(TYPOGRAPHY_MIN_SIZE_PX);
pub const TITLE: Pixels = px(TYPOGRAPHY_MIN_SIZE_PX + 2.);
/// Alto de línea de los listados monoespaciados.
pub const ROW: Pixels = px(18.);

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
        NodeStatus::Failed => "Fallida",
    }
}

/// La persona rechazó el trabajo: el gate llegó a tener algo que revisar.
pub fn rejected(node: &Node) -> bool {
    node.spec.kind == NodeKind::Gate && node.status == NodeStatus::Failed && node.commit.is_some()
}

pub fn workflow_color(status: WorkflowStatus) -> Rgba {
    match status {
        WorkflowStatus::Queued => COLOR_SEMANTIC_QUEUED,
        WorkflowStatus::Running => COLOR_SEMANTIC_RUNNING,
        WorkflowStatus::Checkpoint => COLOR_SEMANTIC_CHECKPOINT,
        WorkflowStatus::Fault => COLOR_SEMANTIC_FAULT,
        WorkflowStatus::Completed => COLOR_SEMANTIC_VERIFIED,
    }
}

/// Qué se pide a la persona y con qué color.
pub fn attention_look(kind: AttentionKind) -> (&'static str, Rgba) {
    match kind {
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
        EventKind::Spawn => ("CREADO", COLOR_ACCENT_STARLIGHT),
        EventKind::Started => ("INICIO", COLOR_SEMANTIC_RUNNING),
        EventKind::Tool => ("ACCIÓN", COLOR_SEMANTIC_RUNNING),
        EventKind::Handoff => ("RELEVO", COLOR_SYNTAX_KEYWORD),
        EventKind::Gate => ("REVISIÓN", COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Merged => ("ENTREGADO", COLOR_SEMANTIC_VERIFIED),
        EventKind::Fault => ("FALLO", COLOR_SEMANTIC_FAULT),
        EventKind::Retry => ("REINTENTO", COLOR_SEMANTIC_CHECKPOINT),
        EventKind::Directive => ("INSTRUCCIÓN", COLOR_SYNTAX_KEYWORD),
        EventKind::Cancelled => ("CANCELADO", COLOR_SEMANTIC_FAULT),
        EventKind::System => ("SISTEMA", COLOR_TEXT_MUTED),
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
