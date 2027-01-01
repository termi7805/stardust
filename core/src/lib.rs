mod delivery;
pub mod external;
mod github;
mod job;
mod mode;
mod notice;
mod problem;
mod project;
pub mod protocol;
mod queue;
pub mod run;
mod schedule;
mod security;
mod session;
mod spec;
mod spent;
mod task;
pub mod text;
mod tool;
mod usage;
pub mod watch;
mod workflow;
mod worktree;

pub use delivery::{Delivery, DeliveryKind, DeliveryState};
pub use github::GithubRepo;
pub use job::{
    Attention, AttentionKind, DiffStat, Event, EventKind, Job, JobId, JobStatus, Node, NodeStatus,
    Past, Subject, TransitionError, Verb,
};
pub use mode::{ModeSupport, PERMISSION_WAIT, PermissionDecision, PermissionMode};
pub use notice::{Notice, Scope};
pub use problem::{Action, Failure, PathText, Problem};
pub use project::{Place, Project, ProjectDefaults, ProjectId, SecurityDefault};
pub use queue::{MAX_QUEUED, MAX_QUEUED_BYTES, Pause, Queue, QueueChange, Queued};
pub use schedule::{Capacity, ready_nodes};
pub use security::{Level, Verdict, Warning};
pub use session::{
    Attachment, MAX_ATTACHED_MB, MAX_ATTACHMENTS, SessionId, StillWorking, split_text,
};
pub use spec::{
    Backend, EdgeSpec, Engine, FixLoop, JobSpec, MAX_FIXES, NodeId, NodeKind, NodeSpec, Role,
    SpecError, Traits, split_model, valid_effort,
};
pub use spent::Spent;
pub use task::{ProjectTask, TaskKind, TaskStatus};
pub use text::is_deceptive;
pub use tool::{ToolCall, ToolEnd, ToolKind, ToolStep};
pub use usage::{Access, Billing, Usage, UsageNote, UsageRead, UsageWindow};
pub use workflow::{Engines, Workflow};
pub use worktree::{
    Entry as WorktreeEntry, Origin, Snapshot, Worktree, WorktreeError, WorktreeId, WorktreeStatus,
};

#[cfg(test)]
fn test_spec() -> JobSpec {
    let id = |s: &str| NodeId::try_from(s).unwrap();
    let agent =
        || NodeKind::Agent { prompt: "haz algo".into(), engine: Engine::default(), may_ask: true };
    let node = |s: &str, role, kind| NodeSpec {
        id: id(s),
        name: s.into(),
        role,
        kind,
        needs_findings: None,
    };
    let edge = |a: &str, b: &str| EdgeSpec { from: id(a), to: id(b), label: String::new() };
    JobSpec {
        name: "Demo".into(),
        repo: if cfg!(windows) { "C:/repo" } else { "/repo" }.into(),
        base_branch: "main".into(),
        delivery: DeliveryKind::Merge,
        task: "la tarea".into(),
        permission_mode: None,
        workflow: Workflow {
            name: "Prueba".into(),
            nodes: vec![
                node("plan", Role::Planner, agent()),
                node("work", Role::Backend, agent()),
                node("verify", Role::Verifier, NodeKind::Command { run: "true".into(), fix: None }),
                node("gate", Role::Gate, NodeKind::Gate),
            ],
            edges: vec![edge("plan", "work"), edge("work", "verify"), edge("verify", "gate")],
        },
    }
}
