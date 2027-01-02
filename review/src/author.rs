use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

use serde::{Deserialize, Serialize};
use stardust_core::{Backend, Engine, Job, Node, NodeId, NodeKind, split_model};
use stardust_system::process::quiet;

use crate::run_until;

pub const HISTORY_FORMAT: u32 = 1;
const SHORT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub agent: Backend,
    pub model: Option<String>,
}

pub fn word(agent: Backend) -> &'static str {
    match agent {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
        Backend::Opencode => "opencode",
        Backend::Antigravity => "antigravity",
    }
}

impl Author {
    pub fn new(agent: Backend, model: Option<&str>) -> Self {
        let plain = |model: &str| {
            let model = model.split('#').next().unwrap_or(model);
            split_model(agent, model).0.to_owned()
        };
        Self { agent, model: model.map(plain) }
    }

    pub fn before(job: &Job, gate: &NodeId) -> Option<Self> {
        let mut pending = vec![gate];
        let mut seen: Vec<&NodeId> = vec![];
        let mut authors = vec![];
        while let Some(id) = pending.pop() {
            for node in job.upstream(id) {
                if seen.contains(&&node.spec.id) {
                    continue;
                }
                seen.push(&node.spec.id);
                let changed = !node.skipped && node.diff.files > 0;
                if !(changed && node.spec.kind.is_security()) {
                    pending.push(&node.spec.id);
                }
                if !changed {
                    continue;
                }
                if let Some(fixer) = Self::fixer(node) {
                    authors.push(fixer);
                    continue;
                }
                let NodeKind::Agent { engine, .. } = &node.spec.kind else { return None };
                if !node.past.is_empty() {
                    return None;
                }
                authors.push(Self::of_engine(engine, node.model.as_deref()));
            }
        }
        Self::common(&authors)
    }

    fn fixer(node: &Node) -> Option<Self> {
        let NodeKind::Security { fix, .. } = &node.spec.kind else { return None };
        Some(Self::of_engine(&fix.engine, node.model.as_deref()))
    }

    pub fn of_engine(engine: &Engine, used: Option<&str>) -> Self {
        Self::new(engine.backend, used.or(engine.model.as_deref()))
    }

    pub fn common(all: &[Self]) -> Option<Self> {
        let first = all.first()?;
        if all.iter().any(|one| one.agent != first.agent) {
            return None;
        }
        let same = all.iter().all(|one| one.model == first.model);
        Some(Self { agent: first.agent, model: first.model.clone().filter(|_| same) })
    }

    pub fn words(&self) -> Vec<String> {
        let agent = format!("--agent={}", word(self.agent));
        let model = self.model.as_ref().map(|model| format!("--model={model}"));
        std::iter::once(agent).chain(model).collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    history_format: Option<u32>,
    #[serde(default)]
    earlier_result: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub history: bool,
    pub earlier: bool,
}

pub fn history_format(answer: &[u8]) -> Option<u32> {
    serde_json::from_slice::<Info>(answer).ok()?.history_format
}

pub fn offers(program: &Path) -> Offers {
    offers_until(program, &AtomicBool::new(false))
}

pub(crate) fn offers_until(program: &Path, stop: &AtomicBool) -> Offers {
    let mut command = quiet(program);
    command.arg("info");
    let answer = run_until(command, SHORT, stop).ok();
    let info = answer.and_then(|(_, answer, _)| serde_json::from_slice::<Info>(&answer).ok());
    info.map_or_else(Offers::default, |info| Offers {
        history: info.history_format == Some(HISTORY_FORMAT),
        earlier: info.earlier_result,
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command};

    use stardust_core::{DeliveryKind, DiffStat, Engines, JobId, JobSpec, Workflow};

    use super::*;

    #[test]
    fn names_are_always_the_same() {
        let author = |agent, model| Author::new(agent, model).words();
        let words = author(Backend::Antigravity, Some("gemini-3-pro-high"));
        assert_eq!(words, ["--agent=antigravity", "--model=gemini-3-pro"]);
        let words = author(Backend::Opencode, Some("a/b-1#high"));
        assert_eq!(words, ["--agent=opencode", "--model=a/b-1"]);
        assert_eq!(author(Backend::Codex, None), ["--agent=codex"]);
        let one = |agent, model| Author::new(agent, Some(model));
        let (a, b) = (one(Backend::Claude, "a"), one(Backend::Claude, "b"));
        assert_eq!(Author::common(&[a.clone(), a.clone()]), Some(a.clone()));
        let same_agent = Author { agent: Backend::Claude, model: None };
        assert_eq!(Author::common(&[a.clone(), b]), Some(same_agent));
        assert_eq!(Author::common(&[a, one(Backend::Codex, "a")]), None);
        assert_eq!(Author::common(&[]), None);
    }

    #[test]
    fn a_workflow_only_has_an_author_if_a_single_agent_changed_things() {
        let spec = JobSpec {
            permission_mode: None,
            name: "x".into(),
            repo: if cfg!(windows) { "C:/r" } else { "/r" }.into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: DeliveryKind::Merge,
            workflow: Workflow::standard("", "true", &Engines::default()),
        };
        let mut job = Job::new(JobId(1), spec, 0).unwrap();
        let is_gate = |kind: &NodeKind| *kind == NodeKind::Gate;
        let gate = job.nodes.iter().find(|node| is_gate(&node.spec.kind)).unwrap().spec.id.clone();
        assert_eq!(Author::before(&job, &gate), None, "nadie ha cambiado nada");
        let at = |job: &Job, wanted: fn(&NodeKind) -> bool| {
            job.nodes.iter().position(|node| wanted(&node.spec.kind)).unwrap()
        };
        let agent = at(&job, |kind| matches!(kind, NodeKind::Agent { .. }));
        let command = at(&job, |kind| matches!(kind, NodeKind::Command { .. }));
        let changed = DiffStat { files: 1, ..DiffStat::default() };
        job.nodes[agent].diff = changed;
        job.nodes[agent].model = Some("claude-x".into());
        let author = Author::before(&job, &gate).unwrap();
        assert_eq!(author.words(), ["--agent=claude", "--model=claude-x"]);

        job.secure(Some(2)).unwrap();
        let phase = at(&job, NodeKind::is_security);
        let id = job.nodes[phase].spec.id.clone();
        assert_eq!(Author::before(&job, &id), Some(author.clone()), "antes de corregir");
        assert_eq!(Author::before(&job, &gate), Some(author), "la fase no ha cambiado nada");
        job.nodes[phase].diff = changed;
        job.nodes[phase].model = Some("claude-y".into());
        let fixer = Author::before(&job, &gate).unwrap();
        assert_eq!(fixer.words(), ["--agent=claude", "--model=claude-y"], "ya revisó lo demás");
        job.nodes[phase].diff = DiffStat::default();
        job.nodes[command].diff = changed;
        assert_eq!(Author::before(&job, &gate), None, "una orden también ha cambiado cosas");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_told_to_a_stardome_that_would_not_understand_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("stardome");
        let draft = program.with_extension("draft");
        for (answer, kept) in [("{}", false), (r#"{"historyFormat":1}"#, true)] {
            fs::write(&draft, format!("#!/bin/sh\necho '{answer}'\n")).unwrap();
            fs::set_permissions(&draft, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(Command::new("cp").args([&draft, &program]).status().unwrap().success());
            assert_eq!(offers(&program).history, kept);
        }
    }
}
