use std::{collections::HashSet, fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

/// Identificador de nodo. Acaba en rutas y ramas de git, así que solo admite `[a-z0-9-]`,
/// también al deserializar.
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
    /// Un agente de línea de órdenes en modo no interactivo.
    Agent {
        prompt: String,
        #[serde(default)]
        engine: Engine,
        /// Puede detenerse y hacer preguntas a la persona en vez de dar un resultado.
        #[serde(default)]
        may_ask: bool,
    },
    /// Orden de shell, por ejemplo la suite de tests.
    Command {
        run: String,
        #[serde(default)]
        fix: Option<FixLoop>,
    },
    /// Aprobación humana. Si no tiene sucesores, aprobarla entrega el trabajo ([`Delivery`]).
    Gate,
}

/// Si la orden falla, un agente corrige la causa y se repite, hasta `max_attempts` veces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixLoop {
    pub max_attempts: u8,
    #[serde(default)]
    pub engine: Engine,
}

/// La herramienta que ejecuta un agente. Todas corren en el mismo sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// `claude -p`
    #[default]
    Claude,
    /// `codex exec`
    Codex,
    /// `opencode run`
    Opencode,
    /// Antigravity: `agy --print`
    Antigravity,
}

impl Backend {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Opencode, Self::Antigravity];

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Opencode => "OpenCode",
            Self::Antigravity => "Antigravity",
        }
    }
}

/// Qué herramienta y qué modelo usa un agente. El modelo se pasa tal cual, sin traducirlo entre
/// herramientas; `None` deja el predeterminado de cada una.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    #[serde(default)]
    pub backend: Backend,
    #[serde(default)]
    pub model: Option<String>,
}

impl Engine {
    pub fn new(backend: Backend, model: Option<&str>) -> Self {
        Self { backend, model: model.map(Into::into) }
    }

    /// El modelo acaba en los argumentos de la herramienta.
    pub fn valid(&self) -> bool {
        self.model.as_deref().is_none_or(valid_model)
    }
}

/// Qué ocurre al aprobar el último gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Fusión local en la rama base.
    #[default]
    Merge,
    /// Sube una rama y abre un pull request en borrador contra la rama base.
    PullRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: NodeId,
    pub name: String,
    pub role: Role,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSpec {
    pub from: NodeId,
    pub to: NodeId,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSpec {
    pub name: String,
    /// Ruta absoluta del repositorio.
    pub repo: PathBuf,
    pub base_branch: String,
    #[serde(default)]
    pub delivery: Delivery,
    pub nodes: Vec<NodeSpec>,
    pub edges: Vec<EdgeSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    TooManyFixes(NodeId),
    BadModel(String),
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadNodeId(id) => write!(f, "id de nodo no válido: {id:?} (usa a-z, 0-9 y -)"),
            Self::BadName => write!(f, "el nombre está vacío, es muy largo o tiene controles"),
            Self::BadBranch(b) => write!(f, "rama base no válida: {b:?}"),
            Self::RelativeRepo => write!(f, "la ruta del repositorio debe ser absoluta"),
            Self::NodeCount(n) => write!(f, "un workflow admite de 1 a 64 nodos, no {n}"),
            Self::DuplicateNode(id) => write!(f, "nodo repetido: {id}"),
            Self::UnknownNode(id) => write!(f, "un enlace apunta a un nodo inexistente: {id}"),
            Self::DuplicateEdge(a, b) => write!(f, "enlace repetido: {a} → {b}"),
            Self::Cycle => write!(f, "el grafo tiene un ciclo"),
            Self::EmptyWork(id) => write!(f, "el nodo {id} no tiene prompt ni orden"),
            Self::TooManyFixes(id) => write!(f, "{id}: como mucho {MAX_FIXES} correcciones"),
            Self::BadModel(m) => write!(f, "modelo no válido: {m:?}"),
        }
    }
}

impl std::error::Error for SpecError {}

const MAX_FIXES: u8 = 5;

fn valid_name(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 120 && !s.chars().any(char::is_control)
}

/// Acaba como argumento de una herramienta: no puede parecer una opción.
fn valid_model(s: &str) -> bool {
    (1..=120).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./:@#[]".contains(&b))
}

/// Subconjunto conservador de `git check-ref-format`; impide opciones (`-x`) y revspecs.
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

impl WorkflowSpec {
    pub fn validate(&self) -> Result<(), SpecError> {
        if !valid_name(&self.name) || self.nodes.iter().any(|n| !valid_name(&n.name)) {
            return Err(SpecError::BadName);
        }
        if !valid_branch(&self.base_branch) {
            return Err(SpecError::BadBranch(self.base_branch.clone()));
        }
        if !self.repo.is_absolute() {
            return Err(SpecError::RelativeRepo);
        }
        if !(1..=64).contains(&self.nodes.len()) {
            return Err(SpecError::NodeCount(self.nodes.len()));
        }
        let mut ids = HashSet::new();
        for node in &self.nodes {
            if !ids.insert(&node.id) {
                return Err(SpecError::DuplicateNode(node.id.clone()));
            }
            let engine = match &node.kind {
                NodeKind::Agent { engine, .. } => Some(engine),
                NodeKind::Command { fix, .. } => fix.as_ref().map(|f| &f.engine),
                NodeKind::Gate => None,
            };
            if let Some(model) = engine.and_then(|e| e.model.as_ref())
                && !valid_model(model)
            {
                return Err(SpecError::BadModel(model.clone()));
            }
            let work = match &node.kind {
                NodeKind::Agent { prompt, .. } => prompt,
                NodeKind::Command { fix: Some(fix), .. } if fix.max_attempts > MAX_FIXES => {
                    return Err(SpecError::TooManyFixes(node.id.clone()));
                }
                NodeKind::Command { run, .. } => run,
                NodeKind::Gate => continue,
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
        // Kahn: si alguna ronda no libera nodos, lo que queda es un ciclo.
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

    fn spec() -> WorkflowSpec {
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
            let spec = WorkflowSpec { base_branch: bad.into(), ..spec() };
            assert!(matches!(spec.validate(), Err(SpecError::BadBranch(_))), "{bad:?}");
        }
        let spec = WorkflowSpec { base_branch: "feat/oauth_device-2.0".into(), ..spec() };
        assert_eq!(spec.validate(), Ok(()));
    }

    #[test]
    fn rejects_cycles_unknown_and_duplicate_edges() {
        let id = |s: &str| NodeId::try_from(s).unwrap();
        let edge = |a: &str, b: &str| EdgeSpec { from: id(a), to: id(b), label: String::new() };
        let with = |e| {
            let mut s = spec();
            s.edges.push(e);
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
            let NodeKind::Agent { engine, .. } = &mut spec.nodes[0].kind else { panic!() };
            *engine = Engine::new(Backend::Opencode, Some(model));
            assert_eq!(spec.validate().is_ok(), ok, "{model}");
        }
    }
}
