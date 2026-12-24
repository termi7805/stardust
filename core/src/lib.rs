//! Dominio de Stardust. Sin E/S: solo datos, transiciones y reglas de planificación.

mod github;
mod project;
pub mod protocol;
mod schedule;
mod session;
mod spec;
mod template;
mod text;
mod usage;
mod workflow;

pub use github::GithubRepo;
pub use project::{Place, Project, ProjectId};
pub use schedule::{Capacity, ready_nodes};
pub use session::{Conversation, Entry, Session, SessionId, SessionStatus, Update, split_text};
pub use spec::{
    Backend, Delivery, EdgeSpec, Engine, FixLoop, NodeId, NodeKind, NodeSpec, Role, SpecError,
    WorkflowSpec,
};
pub use template::{Engines, Job};
pub use text::is_deceptive;
pub use usage::{Access, Billing, Usage, UsageWindow};
pub use workflow::{
    Attention, AttentionKind, DiffStat, Event, EventKind, Node, NodeStatus, StepStatus, ToolStep,
    TransitionError, Workflow, WorkflowId, WorkflowStatus,
};

/// plan → work → verify → gate.
#[cfg(test)]
fn test_spec() -> WorkflowSpec {
    let id = |s: &str| NodeId::try_from(s).unwrap();
    let agent =
        || NodeKind::Agent { prompt: "haz algo".into(), engine: Engine::default(), may_ask: true };
    let node = |s: &str, role, kind| NodeSpec { id: id(s), name: s.into(), role, kind };
    let edge = |a: &str, b: &str| EdgeSpec { from: id(a), to: id(b), label: String::new() };
    WorkflowSpec {
        name: "Demo".into(),
        repo: "/repo".into(),
        base_branch: "main".into(),
        delivery: Delivery::Merge,
        nodes: vec![
            node("plan", Role::Planner, agent()),
            node("work", Role::Backend, agent()),
            node("verify", Role::Verifier, NodeKind::Command { run: "true".into(), fix: None }),
            node("gate", Role::Gate, NodeKind::Gate),
        ],
        edges: vec![edge("plan", "work"), edge("work", "verify"), edge("verify", "gate")],
    }
}
