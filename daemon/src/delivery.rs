use std::fmt::Write;

use stardust_core::{Job, JobId, Node, NodeId, NodeKind, Role};

use crate::{
    prompt::ancestors,
    text::{clip, reveal, visible_line},
};

const MAX_SECTION_BYTES: usize = 12 * 1024;

pub fn branch(id: JobId, name: &str) -> String {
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

pub fn title(wf: &Job) -> String {
    visible_line(&wf.spec.name)
}

pub fn body(wf: &Job, gate: &NodeId) -> String {
    let mut phases = ancestors(wf, gate);
    phases.reverse();
    let agents = |filter: fn(&Node) -> bool| {
        let mut out = String::new();
        for n in phases.iter().filter(|n| filter(n) && !n.summary.is_empty()) {
            let text = inert(&clip(&reveal(&n.summary), MAX_SECTION_BYTES));
            let _ = write!(out, "\n### {}\n\n{text}\n", inert(&visible_line(&n.spec.name)));
        }
        out
    };
    let mut checks = String::new();
    for n in &phases {
        if let NodeKind::Command { run, .. } = &n.spec.kind {
            let run = clip(&reveal(run), 1000).replace('\n', "\n      ");
            let name = inert(&visible_line(&n.spec.name));
            let how = match n.skipped {
                true => "skipped, since nothing had changed after the previous check",
                false => "passed",
            };
            let _ = write!(checks, "\n- {name}: {how}\n\n      {run}\n");
        }
    }
    let mut out = String::new();
    let mut section = |title: &str, text: String| {
        if !text.is_empty() {
            let _ = write!(out, "## {title}\n{text}\n");
        }
    };
    let writes = |n: &Node| matches!(n.spec.kind, NodeKind::Agent { .. }) && !n.spec.is_read_only();
    section("What changes", agents(writes));
    section("Criteria and plan", agents(|n| n.spec.is_read_only() && n.spec.role == Role::Planner));
    section("Review", agents(|n| n.spec.is_read_only() && n.spec.role == Role::Verifier));
    section("Checks", checks);
    out.push_str("---\nPrepared by agents with Stardust and approved by a person.\n");
    out
}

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
        let id = JobId(3);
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
