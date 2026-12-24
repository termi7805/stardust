//! Lo que se publica en GitHub tras la aprobación.

use std::fmt::Write;

use stardust_core::{Node, NodeId, NodeKind, Role, Workflow, WorkflowId};

use crate::{
    prompt::{ancestors, is_read_only},
    text::{clip, visible, visible_line},
};

const MAX_SECTION_BYTES: usize = 12 * 1024;

/// Rama remota: `stardust/wf-3-arregla-el-login`.
pub fn branch(id: WorkflowId, name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        };
        if c != '-' || !(slug.is_empty() || slug.ends_with('-')) {
            slug.push(c);
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    format!("stardust/wf-{}-{}", id.0, if slug.is_empty() { "job" } else { slug })
}

pub fn title(wf: &Workflow) -> String {
    inert(&visible_line(&wf.spec.name))
}

pub fn body(wf: &Workflow, gate: &NodeId) -> String {
    let mut phases = ancestors(wf, gate);
    phases.reverse();
    let agents = |filter: fn(&Node) -> bool| {
        let mut out = String::new();
        for n in phases.iter().filter(|n| filter(n) && !n.summary.is_empty()) {
            let text = inert(&clip(&visible(&n.summary), MAX_SECTION_BYTES));
            let _ = write!(out, "\n### {}\n\n{text}\n", inert(&visible_line(&n.spec.name)));
        }
        out
    };
    let mut checks = String::new();
    for n in &phases {
        if let NodeKind::Command { run, .. } = &n.spec.kind {
            // Como bloque sangrado: la orden no puede cerrar el formato ni mencionar a nadie.
            let run = clip(&visible(run), 1000).replace('\n', "\n      ");
            let name = inert(&visible_line(&n.spec.name));
            let _ = write!(checks, "\n- {name}: superada\n\n      {run}\n");
        }
    }
    let mut out = String::new();
    let mut section = |title: &str, text: String| {
        if !text.is_empty() {
            let _ = write!(out, "## {title}\n{text}\n");
        }
    };
    let writes = |n: &Node| matches!(n.spec.kind, NodeKind::Agent { .. }) && !is_read_only(n);
    section("Qué cambia", agents(writes));
    section("Criterios y plan", agents(|n| is_read_only(n) && n.spec.role == Role::Planner));
    section("Revisión", agents(|n| is_read_only(n) && n.spec.role == Role::Verifier));
    section("Comprobaciones", checks);
    out.push_str("---\nPreparado por agentes con Stardust y aprobado por una persona.\n");
    out
}

/// Texto de agentes sin efectos en GitHub: ni menciones, ni referencias que cierren issues, ni
/// comentarios HTML ocultos a quien revise.
fn inert(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => out.push_str("&lt;"),
            '@' => out.push_str("@\u{200b}"),
            '#' if chars.peek().is_some_and(char::is_ascii_digit) => out.push_str("#\u{200b}"),
            // `fixes https://github.com/…/issues/5` también cierra.
            '/' if out.ends_with("issues") || out.ends_with("pull") => out.push_str("/\u{200b}"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_is_a_safe_slug() {
        let id = WorkflowId(3);
        assert_eq!(branch(id, "Añade: el LOGIN  (v2)!"), "stardust/wf-3-anade-el-login-v2");
        assert_eq!(branch(id, "日本 ../.. --x"), "stardust/wf-3-x");
        assert_eq!(branch(id, "…"), "stardust/wf-3-job");
        assert!(branch(id, &"a ".repeat(60)).len() < 60);
    }

    #[test]
    fn agent_text_has_no_side_effects_on_github() {
        let text =
            inert("fixes #12, cc @ana <!-- oculto --> closes https://github.com/a/b/issues/5");
        for bad in ["#12", "@ana", "<!--", "issues/5"] {
            assert!(!text.contains(bad), "{bad}");
        }
        assert_eq!(inert("## Título\n- a/b"), "## Título\n- a/b");
    }
}
