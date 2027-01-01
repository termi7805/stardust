use serde::{Deserialize, Serialize};

use crate::{Engine, Failure, JobId, PathText};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Default,
    Project { name: String },
    Session,
    Workflow,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    Started { engine: Option<Engine>, attempt: u32 },
    PreparingReview { attempt: u32 },
    Asks { question: String, more: u32 },
    JobLeftovers { job: JobId, left: Vec<Failure> },
    Failed(Failure),
    JobCreated { name: String },
    JobDiscarded { job: JobId, name: String },
    Approved,
    Rejected { reason: String },
    Answered { text: String },
    Directive { text: String },
    Requeued,
    Secured { attempts: u8 },
    Unsecured,
    Tool { tool: String, detail: String },
    ToolsSkipped,
    ToolsHidden,
    AwaitingApproval,
    Finished,
    Skipped,
    Stopped,
    Running,
    Paused,
    Cloned { path: PathText },
    SessionOpened { title: String },
    SessionArchived,
    SessionRestored,
    ConversationDeleted { title: String },
    TurnFailed,
    NotPrepared,
    LimitReached,
    TurnStopped,
    AgentReplaced,
    ModelRefused { refused: Engine, kept: Engine },
    Merged { base: String, commit: String },
    PullRequest { url: String },
    PullRequestMerged { url: String },
    PullRequestClosed { url: String },
    PullRequestReopened { url: String },
    SandboxUnavailable { scope: Scope },
    Retired,
    RetiredKeepingBranch,
    Text { text: String },
}
