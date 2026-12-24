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

/// Sin escapar: GitHub no interpreta Markdown ni entidades en los títulos.
pub fn title(wf: &Workflow) -> String {
    visible_line(&wf.spec.name)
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

/// Texto de agentes sin HTML oculto a quien revise ni entidades: GitHub las decodifica antes de
/// buscar menciones y «fixes #1», así que `&commat;ana` avisaría a alguien. Las menciones y
/// cierres escritos tal cual los desactiva `stardust_runtime::github`, el último en tocar el texto:
/// un carácter invisible puesto aquí lo haría visible.
fn inert(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' if starts_entity(&text[i + 1..]) => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
    out
}

/// Lo que sigue a `&` forma una entidad. `&self` o `a && b` se quedan como están: dentro de código
/// GitHub mostraría el escape.
fn starts_entity(rest: &str) -> bool {
    let name = rest.strip_prefix('#').unwrap_or(rest);
    let end = name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len());
    end > 0 && name[end..].starts_with(';')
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
    fn agent_text_hides_nothing_and_has_no_entities() {
        let text = inert("&#x40;ana &#64;ana &commat;ana fixes &num;5 <!-- oculto --> &amp;#64;");
        assert_eq!(
            text,
            "&amp;#x40;ana &amp;#64;ana &amp;commat;ana fixes &amp;num;5 &lt;!-- oculto --> \
             &amp;amp;#64;"
        );
        for same in ["## Título\n- a/b", "`&self`, a && b; &; &ñ; &#", "@ana"] {
            assert_eq!(inert(same), same);
        }
    }
}
