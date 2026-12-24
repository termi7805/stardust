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
    /// Claude Code en modo no interactivo.
    Agent {
        prompt: String,
        #[serde(default)]
        model: Option<String>,
    },
    /// Orden de shell, por ejemplo la suite de tests.
    Command { run: String },
    /// Aprobación humana. Si no tiene sucesores, aprobarla fusiona en la rama base.
    Gate,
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
        }
    }
}

impl std::error::Error for SpecError {}

fn valid_name(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 120 && !s.chars().any(char::is_control)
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
            let work = match &node.kind {
                NodeKind::Agent { prompt, .. } => prompt,
                NodeKind::Command { run } => run,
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

    /// Fija el modelo de todos los agentes; `None` deja el predeterminado de Claude Code.
    pub fn with_model(mut self, choice: Option<&str>) -> Self {
        for node in &mut self.nodes {
            if let NodeKind::Agent { model, .. } = &mut node.kind {
                *model = choice.map(Into::into);
            }
        }
        self
    }

    /// Flujo por defecto: planificar → implementar → verificar → aprobar.
    pub fn standard(
        name: &str,
        repo: PathBuf,
        base_branch: &str,
        task: &str,
        verify: &str,
    ) -> Self {
        let node = |id: &str, name: &str, role, kind| NodeSpec {
            id: id.try_into().expect("id constante"),
            name: name.into(),
            role,
            kind,
        };
        let edge = |from: &str, to: &str, label: &str| EdgeSpec {
            from: from.try_into().expect("id constante"),
            to: to.try_into().expect("id constante"),
            label: label.into(),
        };
        Self {
            name: name.into(),
            repo,
            base_branch: base_branch.into(),
            nodes: vec![
                node(
                    "plan",
                    "Planner",
                    Role::Planner,
                    NodeKind::Agent {
                        prompt: format!(
                            "Analiza el repositorio y prepara un plan breve y concreto para esta \
                             tarea. No modifiques ningún archivo; responde solo con el plan.\n\n{task}"
                        ),
                        model: None,
                    },
                ),
                node(
                    "work",
                    "Worker",
                    Role::Backend,
                    NodeKind::Agent {
                        prompt: format!(
                            "Implementa esta tarea siguiendo el plan recibido.\n\n{task}"
                        ),
                        model: None,
                    },
                ),
                node(
                    "verify",
                    "Verifier",
                    Role::Verifier,
                    NodeKind::Command { run: verify.into() },
                ),
                node("gate", "Release Gate", Role::Gate, NodeKind::Gate),
            ],
            edges: vec![
                edge("plan", "work", "plan"),
                edge("work", "verify", "build"),
                edge("verify", "gate", "qa-report"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> WorkflowSpec {
        WorkflowSpec::standard("Demo", "/repo".into(), "main", "haz algo", "true")
    }

    #[test]
    fn standard_spec_is_valid() {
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
}
