use serde::{Deserialize, Serialize};

use crate::spec::{Backend, EdgeSpec, Engine, FixLoop, NodeId, NodeKind, NodeSpec, Role};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Engines {
    pub deep: Engine,
    pub standard: Engine,
}

impl Engines {
    pub fn recommended() -> Self {
        Self {
            deep: Engine::new(Backend::Claude, Some("opus")),
            standard: Engine::new(Backend::Claude, Some("sonnet")),
        }
    }

    pub fn all(engine: Engine) -> Self {
        Self { deep: engine.clone(), standard: engine }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub name: String,
    pub nodes: Vec<NodeSpec>,
    pub edges: Vec<EdgeSpec>,
}

const TASK: &str = "{task}";
const NOTHING_CRITICAL: &str = "CRITICAL: 0";
const MAX_GATE_FIXES: u8 = 3;

pub(crate) fn finds_nothing(review: &str) -> bool {
    let mut lines = review.lines().map(str::trim).rev().skip_while(|line| line.is_empty());
    lines.next() == Some(NOTHING_CRITICAL) && !lines.any(|line| line.contains("CRITICAL"))
}

impl Workflow {
    pub fn standard(setup: &str, check: &str, engines: &Engines) -> Self {
        let agent = |prompt: &str, engine: &Engine, may_ask| NodeKind::Agent {
            prompt: prompt.into(),
            engine: engine.clone(),
            may_ask,
        };
        let verify = || NodeKind::Command {
            run: check.into(),
            fix: Some(FixLoop { max_attempts: MAX_GATE_FIXES, engine: engines.standard.clone() }),
        };
        let deep = &engines.deep;
        let mut steps = vec![(
            "context",
            "Context",
            Role::Planner,
            agent(
                "Read the task and the code it affects, without changing anything. Answer with:\n\
                     1. Acceptance criteria that can be checked, taken from the task; do not \
                     invent any.\n\
                     2. Reasonable assumptions where the task is not clear.\n\
                     3. Plan: what to change and which test proves each criterion.\n\
                     4. Map of the code: files and line ranges that matter.\n\n\
                     Ask only if a decision is missing that a person has to make and that has no \
                     reasonable default.\n\nTask:\n{task}",
                deep,
                true,
            ),
        )];
        if !setup.trim().is_empty() {
            let run = setup.into();
            let kind = NodeKind::Command { run, fix: None };
            steps.push(("preflight", "Preflight", Role::Schema, kind));
        }
        steps.extend([
            (
                "implement",
                "Implement",
                Role::Backend,
                agent(
                    "Implement the task following the analysis you have received. First write the \
                         test for each criterion and check that it fails for the right reason. Do \
                         not loosen or skip tests, and do not change anything the task does not \
                         ask for: if you find something out of scope, mention it in your answer. \
                         End with a short summary of what changes and why.\n\nTask:\n{task}",
                    deep,
                    false,
                ),
            ),
            ("gate", "Gate", Role::Verifier, verify()),
            (
                "review",
                "Review",
                Role::Verifier,
                agent(
                    "Review the changes of this branch against the task, looking for what is \
                         wrong. Do not change files: the check has already passed. Report only what \
                         you can point to: a criterion that is not met, an input that breaks it or \
                         a change nobody asked for. Mark each finding as CRITICAL or IMPROVEMENT, \
                         with its file and line. If there are none, say so. Whatever the \
                         language of your answer, end it with a line that only says how many \
                         critical findings there are, exactly like this: `CRITICAL: 0`. Do not \
                         write CRITICAL for anything else.\n\nTask:\n{task}",
                    deep,
                    false,
                ),
            ),
            (
                "fixes",
                "Fixes",
                Role::Backend,
                agent(
                    "You have received a review of the changes of this branch. Try to refute each \
                         CRITICAL finding by reading the code. Fix only the ones you confirm, with \
                         a minimal change and starting with the test. Answer with three lists: \
                         fixed, dismissed with the reason, and in doubt. Do not apply the \
                         improvements: list them.\n\nTask:\n{task}",
                    &engines.standard,
                    false,
                ),
            ),
            ("final-gate", "Final gate", Role::Verifier, verify()),
            ("approval", "Approval", Role::Gate, NodeKind::Gate),
        ]);

        let id = |s: &str| NodeId::try_from(s).expect("id constante");
        let edges = steps
            .windows(2)
            .map(|w| EdgeSpec { from: id(w[0].0), to: id(w[1].0), label: String::new() })
            .collect();
        let nodes = steps
            .into_iter()
            .map(|(key, name, role, kind)| NodeSpec {
                id: id(key),
                name: name.into(),
                role,
                kind,
                needs_findings: matches!(key, "fixes" | "final-gate").then(|| id("review")),
            })
            .collect();
        Self { name: "Standard".into(), nodes, edges }
    }

    pub fn for_task(self, task: &str) -> Self {
        let mut workflow = self;
        for node in &mut workflow.nodes {
            if let NodeKind::Agent { prompt, .. } = &mut node.kind {
                *prompt = prompt.replace(TASK, task.trim());
            }
        }
        workflow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_workflow_is_valid_and_linear() {
        for (setup, nodes) in [("pnpm install", 8), ("", 7)] {
            let workflow = Workflow::standard(setup, "pnpm check", &Engines::recommended());
            assert_eq!(workflow.validate(), Ok(()));
            assert_eq!((workflow.nodes.len(), workflow.edges.len()), (nodes, nodes - 1));
            assert_eq!(workflow.nodes.last().unwrap().kind, NodeKind::Gate);
        }
    }

    #[test]
    fn only_a_clear_zero_finds_nothing() {
        for clear in ["CRITICAL: 0", "Todo bien.\n- MEJORA: x\n\nCRITICAL: 0\n \n"] {
            assert!(finds_nothing(clear), "{clear}");
        }
        for doubt in [
            "",
            "Todo bien.",
            "CRITICAL: 1",
            "CRITICAL: 00",
            "CRITICAL: 0.",
            "`CRITICAL: 0`",
            "critical: 0",
            "CRITICAL: 0\nAunque falta mirar algo.",
            "- CRITICAL a.rs:3 se cae\n\nCRITICAL: 0",
            "CRITICAL: 2\nCRITICAL: 0",
        ] {
            assert!(!finds_nothing(doubt), "{doubt}");
        }
    }

    #[test]
    fn the_task_reaches_every_agent() {
        let workflow = Workflow::standard("", "true", &Engines::recommended());
        let agents = |w: &Workflow, text: &str| {
            let has = |n: &&NodeSpec| matches!(&n.kind, NodeKind::Agent { prompt, .. } if prompt.contains(text));
            w.nodes.iter().filter(has).count()
        };
        assert_eq!(agents(&workflow, TASK), 4);
        let job = workflow.for_task("  arregla {task} \n");
        assert_eq!(agents(&job, "arregla {task}"), 4);
    }
}
