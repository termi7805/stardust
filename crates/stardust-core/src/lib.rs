//! Dominio de Stardust. Sin E/S: solo datos, transiciones y reglas de planificación.

pub mod protocol;
mod schedule;
mod spec;
mod workflow;

pub use schedule::{Capacity, ready_nodes};
pub use spec::{EdgeSpec, NodeId, NodeKind, NodeSpec, Role, SpecError, WorkflowSpec};
pub use workflow::{
    DiffStat, Event, EventKind, Node, NodeStatus, StepStatus, ToolStep, TransitionError, Workflow,
    WorkflowId, WorkflowStatus,
};
