use std::fmt;

use serde::{Deserialize, Serialize};

use crate::spec::{Delivery, NodeId, NodeKind, NodeSpec, SpecError, WorkflowSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkflowId(pub u32);

impl fmt::Display for WorkflowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WF-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Queued,
    Running,
    /// Gate listo para que decida una persona.
    Checkpoint,
    Verified,
    Failed,
}

/// El acto que se espera de una persona.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// Responder las preguntas de un agente.
    Decide,
    /// Revisar el trabajo terminado y aprobarlo o rechazarlo.
    Review,
    /// Algo falló: corregir la causa o dar una directiva, y reintentar.
    Repair,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attention {
    pub kind: AttentionKind,
    pub node: NodeId,
    pub since: u64,
}

/// Siempre derivado de los nodos; nunca se guarda por separado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    Queued,
    Running,
    Checkpoint,
    Fault,
    Completed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Running,
    Ok,
    Failed,
}

/// Llamada a una herramienta, para el waterfall del Inspector. Tiempos en ms Unix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolStep {
    pub id: String,
    pub tool: String,
    pub detail: String,
    pub status: StepStatus,
    pub started_at: u64,
    pub ended_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(flatten)]
    pub spec: NodeSpec,
    pub status: NodeStatus,
    /// Número de ejecuciones iniciadas. Descarta resultados tardíos de intentos anteriores.
    pub attempt: u32,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub steps: Vec<ToolStep>,
    pub tokens: u64,
    pub cost_usd: f64,
    /// Lo gastado en intentos anteriores.
    #[serde(default)]
    pub past_cost_usd: f64,
    pub diff: DiffStat,
    /// Commit con el resultado del nodo: es lo que reciben sus sucesores.
    pub commit: Option<String>,
    /// Texto que se entrega a los sucesores como contexto.
    pub summary: String,
    pub error: Option<String>,
    /// Si no está vacío, el nodo falló porque necesita que una persona decida.
    #[serde(default)]
    pub questions: Vec<String>,
    /// Líneas de log del intento actual.
    pub log_lines: u64,
    /// Instrucciones humanas; se añaden al prompt del siguiente intento.
    pub directives: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: WorkflowId,
    pub spec: WorkflowHeader,
    pub nodes: Vec<Node>,
    pub created_at: u64,
    /// Resultado de la entrega: el commit fusionado o la URL del pull request.
    #[serde(default)]
    pub delivered: Option<String>,
}

/// La parte del spec que no son nodos; estos viven en [`Workflow::nodes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowHeader {
    pub name: String,
    pub repo: std::path::PathBuf,
    pub base_branch: String,
    #[serde(default)]
    pub delivery: Delivery,
    pub edges: Vec<crate::spec::EdgeSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Spawn,
    Started,
    Tool,
    Handoff,
    Gate,
    Merged,
    Fault,
    Retry,
    Directive,
    Cancelled,
    System,
}

/// Entrada del Event Bus.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Creciente y sin huecos por base de datos.
    pub seq: u64,
    pub at: u64,
    pub workflow: Option<WorkflowId>,
    pub node: Option<NodeId>,
    pub kind: EventKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransitionError {
    UnknownNode(NodeId),
    Invalid { node: NodeId, status: NodeStatus, action: &'static str },
    StaleAttempt,
    DownstreamRunning(NodeId),
    AlreadyDelivered,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNode(id) => write!(f, "no existe el nodo {id}"),
            Self::Invalid { node, status, action } => {
                write!(f, "no se puede {action} {node}: está en estado {status:?}")
            }
            Self::StaleAttempt => write!(f, "resultado de un intento anterior"),
            Self::DownstreamRunning(id) => write!(f, "{id} depende de este nodo y está en marcha"),
            Self::AlreadyDelivered => write!(f, "el workflow ya está entregado"),
        }
    }
}

impl std::error::Error for TransitionError {}

type Result<T = (), E = TransitionError> = std::result::Result<T, E>;

impl Workflow {
    pub fn new(id: WorkflowId, spec: WorkflowSpec, now: u64) -> Result<Self, SpecError> {
        spec.validate()?;
        let nodes = spec
            .nodes
            .into_iter()
            .map(|spec| Node {
                spec,
                status: NodeStatus::Queued,
                attempt: 0,
                started_at: None,
                ended_at: None,
                steps: vec![],
                tokens: 0,
                cost_usd: 0.,
                past_cost_usd: 0.,
                diff: DiffStat::default(),
                commit: None,
                summary: String::new(),
                error: None,
                questions: vec![],
                log_lines: 0,
                directives: vec![],
            })
            .collect();
        let spec = WorkflowHeader {
            name: spec.name,
            repo: spec.repo,
            base_branch: spec.base_branch,
            delivery: spec.delivery,
            edges: spec.edges,
        };
        Ok(Self { id, spec, nodes, created_at: now, delivered: None })
    }

    pub fn status(&self) -> WorkflowStatus {
        let any = |s| self.nodes.iter().any(|n| n.status == s);
        if any(NodeStatus::Failed) {
            WorkflowStatus::Fault
        } else if any(NodeStatus::Checkpoint) {
            WorkflowStatus::Checkpoint
        } else if self.nodes.iter().all(|n| n.status == NodeStatus::Verified) {
            WorkflowStatus::Completed
        } else if self.nodes.iter().all(|n| n.status == NodeStatus::Queued) {
            WorkflowStatus::Queued
        } else {
            WorkflowStatus::Running
        }
    }

    pub fn node(&self, id: &NodeId) -> Result<&Node> {
        self.nodes
            .iter()
            .find(|n| n.spec.id == *id)
            .ok_or_else(|| TransitionError::UnknownNode(id.clone()))
    }

    pub fn node_mut(&mut self, id: &NodeId) -> Result<&mut Node> {
        self.nodes
            .iter_mut()
            .find(|n| n.spec.id == *id)
            .ok_or_else(|| TransitionError::UnknownNode(id.clone()))
    }

    pub fn upstream<'a>(&'a self, id: &'a NodeId) -> impl Iterator<Item = &'a Node> {
        self.nodes
            .iter()
            .filter(move |n| self.spec.edges.iter().any(|e| e.from == n.spec.id && e.to == *id))
    }

    /// Un gate sin sucesores es la salida del workflow: aprobarlo entrega el trabajo.
    pub fn delivers_on_approve(&self, id: &NodeId) -> bool {
        self.node(id).is_ok_and(|n| n.spec.kind == NodeKind::Gate)
            && !self.spec.edges.iter().any(|e| e.from == *id)
    }

    pub fn is_ready(&self, id: &NodeId) -> bool {
        self.node(id).is_ok_and(|n| n.status == NodeStatus::Queued)
            && self.upstream(id).all(|n| n.status == NodeStatus::Verified)
    }

    /// Inicia un intento y devuelve su número. Un gate también pasa por aquí mientras el
    /// daemon prepara el commit de integración que se va a revisar.
    pub fn start(&mut self, id: &NodeId, now: u64) -> Result<u32> {
        if !self.is_ready(id) {
            let status = self.node(id)?.status;
            return Err(TransitionError::Invalid { node: id.clone(), status, action: "iniciar" });
        }
        let node = self.node_mut(id)?;
        node.reset();
        node.status = NodeStatus::Running;
        node.attempt += 1;
        node.started_at = Some(now);
        Ok(node.attempt)
    }

    /// Nodo en marcha, solo si `attempt` es el intento vigente.
    pub fn running_mut(&mut self, id: &NodeId, attempt: u32) -> Result<&mut Node> {
        let node = self.node_mut(id)?;
        if node.attempt != attempt || node.status != NodeStatus::Running {
            return Err(TransitionError::StaleAttempt);
        }
        Ok(node)
    }

    /// Termina bien un intento. Los gates quedan a la espera de una persona.
    pub fn finish(
        &mut self,
        id: &NodeId,
        attempt: u32,
        commit: String,
        diff: DiffStat,
        summary: String,
        now: u64,
    ) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.commit = Some(commit);
        node.diff = diff;
        node.summary = summary;
        if node.spec.kind == NodeKind::Gate {
            node.status = NodeStatus::Checkpoint;
        } else {
            node.status = NodeStatus::Verified;
            node.ended_at = Some(now);
        }
        Ok(())
    }

    pub fn fail(&mut self, id: &NodeId, attempt: u32, error: String, now: u64) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.set_failed(error, now);
        Ok(())
    }

    /// El agente se detuvo porque falta una decisión. Se responde con directiva y reintento.
    pub fn ask(&mut self, id: &NodeId, attempt: u32, questions: Vec<String>, now: u64) -> Result {
        let node = self.running_mut(id, attempt)?;
        node.set_failed("necesita que decidas para continuar".into(), now);
        node.questions = questions;
        Ok(())
    }

    /// Lo que espera a una persona, si hay algo: primero lo que menos cuesta resolver.
    pub fn attention(&self) -> Option<Attention> {
        let kind = |n: &Node| match n.status {
            NodeStatus::Checkpoint => Some(AttentionKind::Review),
            NodeStatus::Failed if !n.questions.is_empty() => Some(AttentionKind::Decide),
            NodeStatus::Failed => Some(AttentionKind::Repair),
            _ => None,
        };
        self.nodes
            .iter()
            .filter_map(|n| {
                let since = n.ended_at.or(n.started_at).unwrap_or(self.created_at);
                Some(Attention { kind: kind(n)?, node: n.spec.id.clone(), since })
            })
            .min_by_key(|a| (a.kind, a.since))
    }

    fn checkpoint_mut(&mut self, id: &NodeId, action: &'static str) -> Result<&mut Node> {
        let node = self.node_mut(id)?;
        if node.status != NodeStatus::Checkpoint {
            return Err(TransitionError::Invalid { node: id.clone(), status: node.status, action });
        }
        Ok(node)
    }

    /// Registra la aprobación. Si [`Self::delivers_on_approve`], llamar tras entregar con éxito.
    /// Repetirla es un error: aprobar nunca reabre el gate.
    pub fn approve(&mut self, id: &NodeId, now: u64) -> Result {
        let node = self.checkpoint_mut(id, "aprobar")?;
        node.status = NodeStatus::Verified;
        node.ended_at = Some(now);
        Ok(())
    }

    pub fn reject(&mut self, id: &NodeId, reason: String, now: u64) -> Result {
        self.checkpoint_mut(id, "rechazar")?.set_failed(reason, now);
        Ok(())
    }

    /// Devuelve a la cola el nodo y todo lo que depende de él.
    pub fn retry(&mut self, id: &NodeId) -> Result<Vec<NodeId>> {
        let node = self.node(id)?;
        if !matches!(node.status, NodeStatus::Failed | NodeStatus::Verified) {
            return Err(TransitionError::Invalid {
                node: id.clone(),
                status: node.status,
                action: "reintentar",
            });
        }
        let delivered =
            |n: &Node| n.status == NodeStatus::Verified && self.delivers_on_approve(&n.spec.id);
        if self.nodes.iter().any(delivered) {
            return Err(TransitionError::AlreadyDelivered);
        }
        let affected = self.with_descendants(id);
        let running = |id: &&NodeId| self.node(id).is_ok_and(|n| n.status == NodeStatus::Running);
        if let Some(id) = affected.iter().find(running) {
            return Err(TransitionError::DownstreamRunning(id.clone()));
        }
        for id in &affected {
            let node = self.node_mut(id)?;
            node.reset();
            node.status = NodeStatus::Queued;
        }
        Ok(affected)
    }

    fn with_descendants(&self, id: &NodeId) -> Vec<NodeId> {
        let mut found = vec![id.clone()];
        let mut next = 0;
        while next < found.len() {
            for e in &self.spec.edges {
                if e.from == found[next] && !found.contains(&e.to) {
                    found.push(e.to.clone());
                }
            }
            next += 1;
        }
        found
    }

    /// Tras reiniciar el daemon no queda ningún proceso: lo que estaba en marcha ha fallado.
    pub fn recover(&mut self, now: u64) -> Vec<NodeId> {
        let mut lost = vec![];
        for node in &mut self.nodes {
            if node.status == NodeStatus::Running {
                node.set_failed("interrumpido al detenerse el daemon".into(), now);
                lost.push(node.spec.id.clone());
            }
        }
        lost
    }
}

impl Workflow {
    /// Coste total, reintentos incluidos.
    pub fn cost_usd(&self) -> f64 {
        self.nodes.iter().map(|n| n.cost_usd + n.past_cost_usd).sum()
    }
}

impl Node {
    /// Borra los resultados del intento; conserva directivas y número de intento.
    fn reset(&mut self) {
        self.started_at = None;
        self.ended_at = None;
        self.steps.clear();
        self.tokens = 0;
        self.past_cost_usd += std::mem::take(&mut self.cost_usd);
        self.diff = DiffStat::default();
        self.commit = None;
        self.summary.clear();
        self.error = None;
        self.questions.clear();
        self.log_lines = 0;
    }

    fn set_failed(&mut self, error: String, now: u64) {
        self.status = NodeStatus::Failed;
        self.error = Some(error);
        self.ended_at = Some(now);
        for step in &mut self.steps {
            if step.status == StepStatus::Running {
                step.status = StepStatus::Failed;
                step.ended_at = Some(now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> NodeId {
        s.try_into().unwrap()
    }

    fn workflow() -> Workflow {
        Workflow::new(WorkflowId(1), crate::test_spec(), 0).unwrap()
    }

    fn pass(wf: &mut Workflow, node: &str) {
        let attempt = wf.start(&id(node), 1).unwrap();
        wf.finish(&id(node), attempt, "abc".into(), DiffStat::default(), "ok".into(), 2).unwrap();
    }

    #[test]
    fn happy_path_waits_for_human() {
        let mut wf = workflow();
        assert_eq!(wf.status(), WorkflowStatus::Queued);
        assert!(wf.start(&id("work"), 1).is_err(), "work depende de plan");
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        assert_eq!(wf.status(), WorkflowStatus::Checkpoint);
        wf.approve(&id("gate"), 3).unwrap();
        assert_eq!(wf.status(), WorkflowStatus::Completed);
        assert!(wf.approve(&id("gate"), 4).is_err(), "aprobar dos veces no reabre el gate");
        assert_eq!(wf.retry(&id("work")), Err(TransitionError::AlreadyDelivered));
    }

    #[test]
    fn retry_requeues_descendants_only() {
        let mut wf = workflow();
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        wf.reject(&id("gate"), "falta un test".into(), 3).unwrap();
        assert_eq!(wf.status(), WorkflowStatus::Fault);
        assert_eq!(wf.retry(&id("work")).unwrap(), [id("work"), id("verify"), id("gate")]);
        assert_eq!(wf.node(&id("plan")).unwrap().status, NodeStatus::Verified);
        assert!(wf.is_ready(&id("work")));
        assert!(!wf.is_ready(&id("verify")));
    }

    #[test]
    fn late_results_from_old_attempts_are_ignored() {
        let mut wf = workflow();
        let old = wf.start(&id("plan"), 1).unwrap();
        wf.running_mut(&id("plan"), old).unwrap().cost_usd = 0.25;
        wf.fail(&id("plan"), old, "timeout".into(), 2).unwrap();
        wf.retry(&id("plan")).unwrap();
        assert_eq!(wf.cost_usd(), 0.25, "reintentar no borra lo gastado");
        let new = wf.start(&id("plan"), 3).unwrap();
        assert_ne!(old, new);
        let late = wf.finish(&id("plan"), old, "abc".into(), DiffStat::default(), String::new(), 4);
        assert_eq!(late, Err(TransitionError::StaleAttempt));
    }

    #[test]
    fn retry_refuses_while_downstream_runs() {
        let mut wf = workflow();
        pass(&mut wf, "plan");
        wf.start(&id("work"), 3).unwrap();
        assert_eq!(wf.retry(&id("plan")), Err(TransitionError::DownstreamRunning(id("work"))));
    }

    #[test]
    fn recover_fails_running_nodes() {
        let mut wf = workflow();
        wf.start(&id("plan"), 1).unwrap();
        assert_eq!(wf.recover(2), [id("plan")]);
        assert_eq!(wf.status(), WorkflowStatus::Fault);
    }

    #[test]
    fn questions_are_answered_with_a_retry() {
        let mut wf = workflow();
        assert_eq!(wf.attention(), None);
        let attempt = wf.start(&id("plan"), 1).unwrap();
        wf.ask(&id("plan"), attempt, vec!["¿A o B?".into()], 2).unwrap();
        let attention = wf.attention().unwrap();
        assert_eq!((attention.kind, attention.since), (AttentionKind::Decide, 2));
        wf.retry(&id("plan")).unwrap();
        assert!(wf.node(&id("plan")).unwrap().questions.is_empty());
        assert_eq!(wf.attention(), None);
    }

    #[test]
    fn failures_and_gates_ask_for_different_acts() {
        let mut wf = workflow();
        let attempt = wf.start(&id("plan"), 1).unwrap();
        wf.fail(&id("plan"), attempt, "timeout".into(), 2).unwrap();
        assert_eq!(wf.attention().unwrap().kind, AttentionKind::Repair);
        wf.retry(&id("plan")).unwrap();
        for n in ["plan", "work", "verify", "gate"] {
            pass(&mut wf, n);
        }
        assert_eq!(wf.attention().unwrap().kind, AttentionKind::Review);
    }
}
