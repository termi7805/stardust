use std::{fmt, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    Backend, JobId, NodeId, PermissionMode, ProjectId, SessionId, SpecError, StillWorking,
    TransitionError, WorktreeError, WorktreeId,
    run::{Refused, Rejected, RunId},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PathText(String);

impl<P: AsRef<Path>> From<P> for PathText {
    fn from(path: P) -> Self {
        Self(path.as_ref().display().to_string())
    }
}

impl fmt::Display for PathText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Failure(pub Vec<Problem>);

impl Failure {
    pub fn other(detail: impl Into<String>) -> Self {
        Problem::Other { detail: detail.into() }.into()
    }

    pub fn has(&self, wanted: impl Fn(&Problem) -> bool) -> bool {
        self.0.iter().any(wanted)
    }

    pub fn under(mut self, problem: Problem) -> Self {
        self.0.insert(0, problem);
        self
    }

    pub fn raw(&self) -> String {
        let parts = self.0.iter().filter_map(|p| match p {
            Problem::Other { detail } => Some(detail.as_str()),
            Problem::ToolEnded { tail, .. } => Some(tail),
            _ => None,
        });
        parts.collect::<Vec<_>>().join("\n")
    }

    pub fn is_stop(&self) -> bool {
        self.has(|p| matches!(p, Problem::Stopped | Problem::Cancelled))
    }

    pub fn is_limit(&self) -> bool {
        self.has(|p| matches!(p, Problem::UsageLimit { .. }))
    }

    pub fn needs_sign_in(&self) -> bool {
        self.signed_out().is_some()
    }

    pub fn signed_out(&self) -> Option<Backend> {
        self.0.iter().find_map(|p| match p {
            Problem::SignedOut { tool, .. } | Problem::SessionExpired { tool } => Some(*tool),
            _ => None,
        })
    }

    pub fn sandbox_needs_account(&self) -> Option<Backend> {
        self.0.iter().find_map(|p| match p {
            Problem::SandboxNeedsAccount { tool } => Some(*tool),
            _ => None,
        })
    }

    pub fn sandbox_closed(&self) -> bool {
        self.has(|p| {
            matches!(p, Problem::SandboxNeedsAccount { .. } | Problem::SandboxNotYet { .. })
        })
    }

    pub fn is_sandbox_error(&self) -> bool {
        self.has(|p| {
            matches!(
                p,
                Problem::NoIsolation
                    | Problem::SandboxNeedsAccount { .. }
                    | Problem::SandboxNotYet { .. }
                    | Problem::MissingProgram { .. }
                    | Problem::NoNetworks
                    | Problem::SandboxFiles
                    | Problem::SandboxProxy
                    | Problem::SandboxProfile
                    | Problem::BadSandboxPath { .. }
                    | Problem::SandboxContainer
                    | Problem::SandboxJob
                    | Problem::SandboxAcl { .. }
                    | Problem::SandboxFailed
                    | Problem::SandboxDied
                    | Problem::NoSystemctl
                    | Problem::HoldsHome
                    | Problem::HoldsRuntimeDir
                    | Problem::LinkedGitFile { .. }
                    | Problem::BadGitFile
            )
        })
    }
}

impl<P: Into<Problem>> From<P> for Failure {
    fn from(problem: P) -> Self {
        Self(vec![problem.into()])
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for Failure {}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Problem {}

impl From<SpecError> for Problem {
    fn from(error: SpecError) -> Self {
        Self::Spec(error)
    }
}

impl From<TransitionError> for Problem {
    fn from(error: TransitionError) -> Self {
        Self::Transition(error)
    }
}

impl From<WorktreeError> for Problem {
    fn from(error: WorktreeError) -> Self {
        Self::Worktree(error)
    }
}

impl From<Refused> for Problem {
    fn from(why: Refused) -> Self {
        Self::Refused(why)
    }
}

impl From<Rejected> for Problem {
    fn from(why: Rejected) -> Self {
        Self::Report(why)
    }
}

impl From<StillWorking> for Problem {
    fn from(StillWorking: StillWorking) -> Self {
        Self::StillWorking
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Spec(SpecError),
    Transition(TransitionError),
    Worktree(WorktreeError),
    Refused(Refused),
    Report(Rejected),
    StillWorking,
    CommandEnded { code: Option<i32>, fixes: u32, tail: String },
    ToolEnded { tool: Backend, code: Option<i32>, silent: bool, tail: String },
    ToolFailed { tool: Backend, code: Option<i32>, reason: String },
    ShuttingDown,
    NoReply,
    BadRequest { detail: String },
    Internal { detail: String },
    NoAnswer { action: Action, secs: u64 },
    CannotOpenRepository,
    TooManyJobs,
    UnknownJob { job: JobId },
    Discarding { job: JobId },
    DeliveryRunning { job: JobId },
    UnknownStep { step: String },
    CannotDo { run: RunId },
    UnknownRun { run: RunId },
    NotWaiting { node: NodeId },
    ContentChanged { node: NodeId },
    NoStartCommit,
    NoQuestions { node: NodeId },
    NothingRunning { job: JobId },
    TooManyDirectives,
    NotAnAgent { node: NodeId },
    NodeDirectives { node: NodeId, max: u32 },
    NoResult,
    NotDelivered,
    TextLength { max: u32 },
    MessageLength { max: u32 },
    TooManyAttachments { max: u32 },
    AttachmentTooBig { name: String, max_mb: u32 },
    NotAFile { name: String },
    CannotAttach { name: String },
    CannotKeepAttachments,
    QueueFull { max: u32, max_kb: u32 },
    NotQueued,
    HiddenCharacters { node: NodeId },
    LongText { node: NodeId, max: u32 },
    LongJob { max: u32 },
    Stopped,
    Cancelled,
    Interrupted,
    NeedsDecision,
    Rejected { reason: String },
    TimedOut { secs: u64 },
    UnexpectedQuestions,
    NoQuestionsAsked,
    QuestionFormat,
    QuestionCount { count: u32, max: u32 },
    CannotReuse,
    FixFailed { round: u32 },
    FixEmpty { round: u32 },
    FixChangedNothing { round: u32, reason: String, tail: String },
    FixSettled { round: u32, reason: String },
    NoStardome,
    StardomeFormat,
    ReviewFailed { reason: String },
    ReviewIncomplete { note: String },
    StillBlocked { count: u32, fixes: u32 },
    NoFinalApproval,
    PhaseStarted { node: NodeId },
    AlreadyCloning,
    TooManyClones,
    NoClone,
    ClonedUnusable { path: PathText },
    NotCloned { path: PathText },
    CloneCancelled,
    CloneSlow { minutes: u64 },
    CloneFailed { repo: String, detail: String },
    EmptyRepository { repo: String },
    BadDestination,
    TakenDestination { path: PathText },
    CannotUse { path: PathText },
    CannotWrite { path: PathText },
    CannotCreate { path: PathText },
    CannotRead { path: PathText },
    CannotDelete { path: PathText },
    UnknownSshHost,
    SshRefused,
    NoSshAccess { repo: String },
    NoAccess { repo: String, ssh: String },
    NoConnection,
    DiskFull,
    NotARepository,
    AddressWithToken,
    OnlyGithub,
    ProjectName { max: u32 },
    SameProject { name: String },
    TooManyProjects,
    BadDefaults,
    UnknownProject { project: ProjectId },
    UnknownWorktree { worktree: WorktreeId },
    UnknownSession { session: SessionId },
    WorkBranch { branch: String },
    NoSessions { tool: Backend },
    TooManySessions,
    TooManyArchived,
    NoMemory { free: u64, needed: u64 },
    AgentClosing,
    AgentStarting,
    CommandChanged,
    AlreadyStarted,
    NothingRunningHere,
    NothingToPrepare,
    NoFreePort,
    NotWorking,
    OtherAgent { tool: Backend },
    EmptyTitle,
    AgentClosed,
    StardustClosed,
    CannotPrepareSession,
    CannotEmptySession,
    NotSaved,
    NotRetired { path: PathText },
    BranchesLeft { branches: String, path: PathText },
    StateSetAside { path: PathText, cause: Failure },
    UnreadableJob { job: JobId, path: PathText, cause: Failure },
    UnreadableWorktree { worktree: WorktreeId },
    UnreadableSession { session: SessionId },
    UnreadableProject,
    NewerState { format: u32 },
    CannotCopyState,
    CannotUpdateState { path: PathText },
    WrongId,
    BadPathText,
    MissingVariable { name: String },
    PositiveInteger { name: String },
    MissingPath { path: PathText },
    NotADirectory { path: PathText },
    ForeignOwner { path: PathText },
    NoIsolation,
    SandboxNeedsAccount { tool: Backend },
    SandboxNotYet { tool: Backend },
    NotPrivate { path: PathText },
    OpenToOthers { path: PathText },
    MustBePrivate { path: PathText },
    NotASocket { path: PathText },
    AlreadyRunning,
    NoAccount,
    SignedOut { tool: Backend, command: String },
    OpencodeSignedOut,
    OpencodeKeys,
    SessionExpired { tool: Backend },
    CannotPrepareAccount,
    AccountAltered { path: PathText },
    AccountBusy { tool: Backend },
    CannotReadKey,
    CannotSaveKey,
    CannotRemoveKey,
    OwnKey { tool: Backend },
    BadKey,
    NotInstalled { tool: Backend },
    OpencodeNeedsKey,
    DamagedAccount { path: PathText },
    BadOpencodeAccount,
    ModelNeedsProvider,
    SeveralProviders,
    NoProviderKey { provider: String },
    UnknownModel { tool: Backend },
    UsageLimit { tool: Backend },
    NoReplyInTime { tool: Backend },
    TooMuchOutput,
    NoModels { tool: Backend },
    NoUsage { tool: Backend },
    UnreadableModels { tool: Backend },
    CheckTimedOut,
    NotAnIssue { number: u64 },
    NotAPullRequest,
    UnexpectedGithub,
    SameBranch,
    NoTitle,
    NoGithubBranch { branch: String },
    BehindGithub { branch: String },
    NotFromBase,
    GithubBranchTaken { branch: String },
    NoOrigin,
    OriginNotGithub,
    GithubSilent,
    NoGithubCli,
    GithubRefused { detail: String },
    Git { action: Action, detail: String },
    NoGit,
    GitSlow,
    GitOutput,
    NotGit,
    NoActiveBranch,
    TooManyNested,
    SquashMismatch,
    BadRef { name: String },
    BadWorktreePath { path: PathText },
    SharedObjects,
    ForeignBranch { branch: String },
    NoBranch { branch: String },
    NodeIsBase,
    BranchInUse { branch: String, path: PathText },
    NoWorktree,
    IgnoredUnknown,
    NestedRepository { path: PathText },
    SpecialFile { path: PathText },
    Submodule,
    CannotClean,
    ForeignWorktree,
    BigFiles { file_mb: u64, total_mb: u64 },
    BadTree,
    BaseRewritten { branch: String, commit: String },
    BaseMoved { branch: String },
    HoldsRepository { path: PathText },
    NotOurWorktree { path: PathText },
    RebaseRunning { branch: String },
    NoCheckout { branch: String },
    GitBusy { path: PathText, state: String },
    DirtyCheckout { path: PathText, files: String },
    MergeConflict { commit: String, files: String },
    FolderReplaced { path: PathText },
    MissingProgram { program: String, package: String },
    NoSystemd,
    NoNetworks,
    BadRunName { name: String },
    SandboxFiles,
    SandboxProxy,
    SandboxProfile,
    BadSandboxPath { path: PathText },
    SandboxContainer,
    SandboxJob,
    SandboxAcl { path: PathText },
    SandboxAclRevert { path: PathText },
    PublishUnavailable,
    CannotOpenWorktree,
    BadGitFile,
    LinkedGitFile { path: PathText },
    HoldsHome,
    HoldsRuntimeDir,
    SandboxFailed,
    SandboxDied,
    CannotStop,
    NoSystemctl,
    StillAlive { unit: String },
    OpencodeAccountOnly { provider: String },
    ModeUnsupported { tool: Backend, mode: PermissionMode, reason: String },
    OpencodeNoAutomatic,
    CodexNeedsAppServer,
    PermissionDenied,
    PermissionTimedOut,
    Other { detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    OpenRepository,
    CheckTools,
    ReadModels,
    ReadUsage,
    ReadIssue,
    ReadBaseBranch,
    ReadBranches,
    ReadDiff,
    ReadCommit,
    ReadSettings,
    ReadOrigin,
    PrepareWorktree,
    UpdateWorktree,
    RemoveWorktree,
    RetireWorktree,
    CompareCommits,
    SaveChanges,
    Merge,
    Squash,
    CreateCommit,
    CheckCheckout,
    OpenPullRequest,
    PushBranch,
    AskGithub,
    UpdateBranch { branch: String },
    FindCommit { commit: String },
    UpdateCheckout { branch: String },
    Run { command: String },
}
