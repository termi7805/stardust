use std::{collections::HashSet, fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{DeliveryKind, PermissionMode, Workflow};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeId(String);

impl NodeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for NodeId {
    type Error = SpecError;

    fn try_from(s: String) -> Result<Self, SpecError> {
        let valid = (1..=40).contains(&s.len())
            && !s.starts_with('-')
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid { Ok(Self(s)) } else { Err(SpecError::BadNodeId(s)) }
    }
}

impl TryFrom<&str> for NodeId {
    type Error = SpecError;

    fn try_from(s: &str) -> Result<Self, SpecError> {
        s.to_owned().try_into()
    }
}

impl From<NodeId> for String {
    fn from(id: NodeId) -> Self {
        id.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Planner,
    Backend,
    Frontend,
    Schema,
    Verifier,
    Gate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeKind {
    Agent {
        prompt: String,
        #[serde(default)]
        engine: Engine,
        #[serde(default)]
        may_ask: bool,
    },
    Command {
        run: String,
        #[serde(default)]
        fix: Option<FixLoop>,
    },
    Security {
        fix: FixLoop,
        #[serde(default)]
        check: Option<String>,
    },
    Gate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixLoop {
    pub max_attempts: u8,
    #[serde(default)]
    pub engine: Engine,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    #[default]
    Claude,
    Codex,
    Opencode,
    Antigravity,
}

pub struct Traits {
    pub label: &'static str,
    pub program: &'static str,
    pub signs_in: bool,
    pub effort_needs_model: bool,
    pub model_levels: &'static [&'static str],
}

impl Backend {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Antigravity, Self::Opencode];

    pub const fn traits(self) -> Traits {
        match self {
            Self::Claude => Traits {
                label: "Claude Code",
                program: "claude",
                signs_in: true,
                effort_needs_model: false,
                model_levels: &[],
            },
            Self::Codex => Traits {
                label: "Codex",
                program: "codex",
                signs_in: true,
                effort_needs_model: false,
                model_levels: &[],
            },
            Self::Opencode => Traits {
                label: "OpenCode",
                program: "opencode",
                signs_in: false,
                effort_needs_model: true,
                model_levels: &[],
            },
            Self::Antigravity => Traits {
                label: "Antigravity",
                program: "agy",
                signs_in: true,
                effort_needs_model: true,
                model_levels: &["none", "low", "medium", "high", "xhigh", "max"],
            },
        }
    }

    pub fn label(self) -> &'static str {
        self.traits().label
    }

    pub fn program(self) -> &'static str {
        self.traits().program
    }
}

pub fn split_model(backend: Backend, model: &str) -> (&str, Option<&str>) {
    match model.rsplit_once('-') {
        Some((name, level)) if backend.traits().model_levels.contains(&level) => {
            (name, Some(level))
        }
        _ => (model, None),
    }
}

const _: fn(Backend) = |backend| {
    const A: Backend = Backend::ALL[0];
    const B: Backend = Backend::ALL[1];
    const C: Backend = Backend::ALL[2];
    const D: Backend = Backend::ALL[3];
    match backend {
        A | B | C | D => {}
    }
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    #[serde(default)]
    pub backend: Backend,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

pub fn valid_effort(effort: &str) -> bool {
    (1..=20).contains(&effort.len())
        && effort.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Engine {
    pub fn new(backend: Backend, model: Option<&str>) -> Self {
        Self { backend, model: model.map(Into::into), effort: None }
    }

    pub fn with_effort(self, effort: Option<&str>) -> Self {
        Self { effort: effort.map(Into::into), ..self }
    }

    pub fn valid(&self) -> bool {
        self.check().is_ok()
    }

    pub fn check(&self) -> Result<(), SpecError> {
        if let Some(model) = self.model.as_deref().filter(|model| !valid_model(model)) {
            return Err(SpecError::BadModel(model.into()));
        }
        if let Some(effort) = self.effort.as_deref().filter(|effort| !valid_effort(effort)) {
            return Err(SpecError::BadEffort(effort.into()));
        }
        let by_model = self.backend.traits().effort_needs_model;
        if by_model && self.effort.is_some() && self.model.is_none() {
            return Err(SpecError::EffortNeedsModel(self.backend));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: NodeId,
    pub name: String,
    pub role: Role,
    pub kind: NodeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_findings: Option<NodeId>,
}

impl NodeSpec {
    pub fn is_read_only(&self) -> bool {
        matches!(self.kind, NodeKind::Agent { .. })
            && matches!(self.role, Role::Planner | Role::Verifier)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSpec {
    pub from: NodeId,
    pub to: NodeId,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    pub name: String,
    pub repo: PathBuf,
    pub base_branch: String,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub delivery: DeliveryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    pub workflow: Workflow,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecError {
    BadNodeId(String),
    BadName,
    BadBranch(String),
    RelativeRepo,
    NodeCount(usize),
    DuplicateNode(NodeId),
    UnknownNode(NodeId),
    DuplicateEdge(NodeId, NodeId),
    Cycle,
    EmptyWork(NodeId),
    TooManyFixes(NodeId, u8),
    BadModel(String),
    BadEffort(String),
    EffortNeedsModel(Backend),
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for SpecError {}

pub const MAX_FIXES: u8 = 5;
pub(crate) const MAX_NODES: usize = 64;

fn valid_name(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 120 && !s.chars().any(char::is_control)
}

fn valid_model(s: &str) -> bool {
    (1..=120).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./:@#[]".contains(&b))
}

fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with(['-', '/', '.'])
        && !s.ends_with(['/', '.'])
        && !s.ends_with(".lock")
        && !s.contains("..")
        && !s.contains("//")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

impl JobSpec {
    pub fn validate(&self) -> Result<(), SpecError> {
        if !valid_name(&self.name) {
            return Err(SpecError::BadName);
        }
        if !valid_branch(&self.base_branch) {
            return Err(SpecError::BadBranch(self.base_branch.clone()));
        }
        if !self.repo.is_absolute() {
            return Err(SpecError::RelativeRepo);
        }
        self.workflow.validate()
    }
}

impl Workflow {
    pub fn validate(&self) -> Result<(), SpecError> {
        if !valid_name(&self.name) || self.nodes.iter().any(|n| !valid_name(&n.name)) {
            return Err(SpecError::BadName);
        }
        if !(1..=MAX_NODES).contains(&self.nodes.len()) {
            return Err(SpecError::NodeCount(self.nodes.len()));
        }
        let mut ids = HashSet::new();
        for node in &self.nodes {
            if !ids.insert(&node.id) {
                return Err(SpecError::DuplicateNode(node.id.clone()));
            }
            let engine = match &node.kind {
                NodeKind::Agent { engine, .. } => Some(engine),
                kind => kind.fix().map(|fix| &fix.engine),
            };
            if let Some(engine) = engine {
                engine.check()?;
            }
            if let Some(review) = &node.needs_findings
                && !self.nodes.iter().any(|n| n.id == *review && n.is_read_only())
            {
                return Err(SpecError::UnknownNode(review.clone()));
            }
            if node.kind.fix().is_some_and(|fix| fix.max_attempts > MAX_FIXES) {
                return Err(SpecError::TooManyFixes(node.id.clone(), MAX_FIXES));
            }
            let work = match &node.kind {
                NodeKind::Agent { prompt, .. } => prompt,
                NodeKind::Command { run, .. } => run,
                NodeKind::Security { check: Some(check), .. } => check,
                NodeKind::Security { check: None, .. } | NodeKind::Gate => continue,
            };
            if work.trim().is_empty() {
                return Err(SpecError::EmptyWork(node.id.clone()));
            }
        }
        let mut pairs = HashSet::new();
        for edge in &self.edges {
            for id in [&edge.from, &edge.to] {
                if !ids.contains(id) {
                    return Err(SpecError::UnknownNode(id.clone()));
                }
            }
            if !pairs.insert((&edge.from, &edge.to)) {
                return Err(SpecError::DuplicateEdge(edge.from.clone(), edge.to.clone()));
            }
        }
        let mut left: Vec<&NodeId> = self.nodes.iter().map(|n| &n.id).collect();
        while !left.is_empty() {
            let blocked: Vec<&NodeId> = left
                .iter()
                .copied()
                .filter(|id| self.edges.iter().any(|e| e.to == **id && left.contains(&&e.from)))
                .collect();
            if blocked.len() == left.len() {
                return Err(SpecError::Cycle);
            }
            left = blocked;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> JobSpec {
        crate::test_spec()
    }

    #[test]
    fn linear_spec_is_valid() {
        assert_eq!(spec().validate(), Ok(()));
    }

    #[test]
    fn node_ids_cannot_escape_paths_or_become_options() {
        for bad in ["", "../x", "a/b", "-x", "A", "a b", "a\n", &"a".repeat(41)] {
            assert!(NodeId::try_from(bad).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<NodeId>("\"../../etc\"").is_err());
    }

    #[test]
    fn rejects_dangerous_branches() {
        for bad in ["", "--upload-pack=x", "a..b", "HEAD~1", "a b", "x.lock", "@{u}", "/a", "a//b"]
        {
            let spec = JobSpec { base_branch: bad.into(), ..spec() };
            assert!(matches!(spec.validate(), Err(SpecError::BadBranch(_))), "{bad:?}");
        }
        let spec = JobSpec { base_branch: "feat/oauth_device-2.0".into(), ..spec() };
        assert_eq!(spec.validate(), Ok(()));
    }

    #[test]
    fn rejects_cycles_unknown_and_duplicate_edges() {
        let id = |s: &str| NodeId::try_from(s).unwrap();
        let edge = |a: &str, b: &str| EdgeSpec { from: id(a), to: id(b), label: String::new() };
        let with = |e| {
            let mut s = spec();
            s.workflow.edges.push(e);
            s.validate()
        };
        assert_eq!(with(edge("gate", "plan")), Err(SpecError::Cycle));
        assert_eq!(with(edge("work", "work")), Err(SpecError::Cycle));
        assert_eq!(with(edge("work", "nope")), Err(SpecError::UnknownNode(id("nope"))));
        assert_eq!(
            with(edge("plan", "work")),
            Err(SpecError::DuplicateEdge(id("plan"), id("work")))
        );
    }

    #[test]
    fn models_cannot_become_options() {
        for (model, ok) in [("opus", true), ("anthropic/claude-x#high", true), ("--yolo", false)] {
            let mut spec = spec();
            let NodeKind::Agent { engine, .. } = &mut spec.workflow.nodes[0].kind else { panic!() };
            *engine = Engine::new(Backend::Opencode, Some(model));
            assert_eq!(spec.validate().is_ok(), ok, "{model}");
        }
    }

    #[test]
    fn agents_keep_their_names() {
        let names = Backend::ALL.map(|b| (serde_json::to_value(b).unwrap(), b.label()));
        let expected = [
            ("claude", "Claude Code"),
            ("codex", "Codex"),
            ("antigravity", "Antigravity"),
            ("opencode", "OpenCode"),
        ];
        assert_eq!(names, expected.map(|(id, label)| (id.into(), label)));
        assert_eq!(Backend::default(), Backend::Claude);
    }

    #[test]
    fn some_tools_only_take_an_effort_with_a_model() {
        let engine = |backend, model| Engine::new(backend, model).with_effort(Some("high"));
        assert!(engine(Backend::Claude, None).valid() && engine(Backend::Codex, None).valid());
        for backend in [Backend::Opencode, Backend::Antigravity] {
            assert_eq!(engine(backend, None).check(), Err(SpecError::EffortNeedsModel(backend)));
            assert!(engine(backend, Some("a/modelo")).valid());
        }
        let bad = Engine::new(Backend::Claude, None).with_effort(Some("--alto"));
        assert_eq!(bad.check(), Err(SpecError::BadEffort("--alto".into())));
    }
}
