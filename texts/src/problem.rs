use stardust_core::{
    Action, Engine, Failure, NodeStatus, Notice, PermissionMode, Problem, Scope, SpecError,
    TransitionError, Verb, WorktreeError,
    external::Denied,
    run::{Refused, Rejected},
};

use crate::t;

pub fn failure(failure: &Failure) -> String {
    failure.0.iter().map(problem).collect::<Vec<_>>().join(": ")
}

fn exit(code: Option<i32>) -> String {
    match code {
        Some(code @ 137) => t!(problem.exit_killed, code = code),
        Some(code) => t!(problem.exit_code, code = code),
        None => t!(problem.exit_gone).into(),
    }
}

fn problem(problem: &Problem) -> String {
    match problem {
        Problem::Other { detail } => detail.clone(),
        Problem::Spec(error) => spec(error),
        Problem::Transition(error) => transition(error),
        Problem::Worktree(error) => worktree(error),
        Problem::Refused(why) => refused(why),
        Problem::Report(why) => rejected(why),
        Problem::QueueFull { max, max_kb } => t!(problem.queue_full, max = max, max_kb = max_kb),
        Problem::NotQueued => t!(problem.not_queued).into(),
        Problem::StillWorking => t!(problem.still_working).into(),
        Problem::CommandEnded { code, fixes: 0, tail } => {
            t!(problem.command_ended, exit = exit(*code), tail = tail)
        }
        Problem::CommandEnded { code, fixes, tail } => {
            t!(problem.command_ended_after, exit = exit(*code), fixes = fixes, tail = tail)
        }
        Problem::ToolEnded { tool, code, silent: false, tail } => {
            t!(problem.tool_ended, tool = tool.label(), exit = exit(*code), tail = tail)
        }
        Problem::ToolEnded { tool, code, silent: true, tail } => {
            t!(problem.tool_silent, tool = tool.label(), exit = exit(*code), tail = tail)
        }
        Problem::ToolFailed { tool, code, reason } => {
            t!(problem.tool_failed, tool = tool.label(), exit = exit(*code), reason = reason)
        }
        Problem::ShuttingDown => t!(problem.shutting_down).into(),
        Problem::NoReply => t!(problem.no_reply).into(),
        Problem::BadRequest { detail } => t!(problem.bad_request, detail = detail),
        Problem::Internal { detail } => t!(problem.internal, detail = detail),
        Problem::NoAnswer { action, secs } => {
            t!(problem.no_answer, action = doing(action), secs = secs)
        }
        Problem::CannotOpenRepository => t!(problem.cannot_open_repository).into(),
        Problem::TooManyJobs => t!(problem.too_many_jobs).into(),
        Problem::UnknownJob { job } => t!(problem.unknown_job, job = job),
        Problem::Discarding { job } => t!(problem.discarding, job = job),
        Problem::DeliveryRunning { job } => t!(problem.delivery_running, job = job),
        Problem::UnknownStep { step } => t!(problem.unknown_step, step = step),
        Problem::UnknownRun { run } => t!(cli.no_job, job = run),
        Problem::CannotDo { run } => t!(problem.cannot_do, run = run),
        Problem::NotWaiting { node } => t!(problem.not_waiting, node = node),
        Problem::ContentChanged { node } => t!(problem.content_changed, node = node),
        Problem::NoStartCommit => t!(problem.no_start_commit).into(),
        Problem::NoQuestions { node } => t!(problem.no_questions, node = node),
        Problem::NothingRunning { job } => t!(problem.nothing_running, job = job),
        Problem::TooManyDirectives => t!(problem.too_many_directives).into(),
        Problem::NotAnAgent { node } => t!(problem.not_an_agent, node = node),
        Problem::NodeDirectives { node, max } => {
            t!(problem.node_directives, node = node, max = max)
        }
        Problem::NoResult => t!(problem.no_result).into(),
        Problem::NotDelivered => t!(problem.not_delivered).into(),
        Problem::TextLength { max } => t!(problem.text_length, max = max),
        Problem::MessageLength { max } => t!(problem.message_length, max = max),
        Problem::TooManyAttachments { max } => t!(problem.too_many_attachments, max = max),
        Problem::AttachmentTooBig { name, max_mb } => {
            t!(problem.attachment_too_big, name = name, max = max_mb)
        }
        Problem::NotAFile { name } => t!(problem.not_a_file, name = name),
        Problem::CannotAttach { name } => t!(problem.cannot_attach, name = name),
        Problem::CannotKeepAttachments => t!(problem.cannot_keep_attachments).into(),
        Problem::HiddenCharacters { node } => t!(problem.hidden_characters, node = node),
        Problem::LongText { node, max } => t!(problem.long_text, node = node, max = max),
        Problem::LongJob { max } => t!(problem.long_job, max = max),
        Problem::Stopped => t!(problem.stopped).into(),
        Problem::Cancelled => t!(problem.cancelled).into(),
        Problem::Interrupted => t!(problem.interrupted).into(),
        Problem::NeedsDecision => t!(problem.needs_decision).into(),
        Problem::Rejected { reason } => t!(problem.rejected, reason = reason),
        Problem::TimedOut { secs } => t!(problem.timed_out, secs = secs),
        Problem::UnexpectedQuestions => t!(problem.unexpected_questions).into(),
        Problem::NoQuestionsAsked => t!(problem.no_questions_asked).into(),
        Problem::QuestionFormat => t!(problem.question_format).into(),
        Problem::QuestionCount { count, max } => {
            t!(problem.question_count, count = count, max = max)
        }
        Problem::CannotReuse => t!(problem.cannot_reuse).into(),
        Problem::FixFailed { round } => t!(problem.fix_failed, round = round),
        Problem::FixEmpty { round } => t!(problem.fix_empty, round = round),
        Problem::FixChangedNothing { round, reason, tail } => {
            t!(problem.fix_changed_nothing, round = round, reason = reason, tail = tail)
        }
        Problem::FixSettled { round, reason } => {
            t!(problem.fix_settled, round = round, reason = reason)
        }
        Problem::NoStardome => t!(findings.missing).into(),
        Problem::StardomeFormat => t!(findings.other_format).into(),
        Problem::ReviewFailed { reason } => t!(findings.failed, reason = reason),
        Problem::ReviewIncomplete { note } => t!(problem.review_incomplete, note = note),
        Problem::StillBlocked { count, fixes: 0 } => t!(problem.only_blocked, count = count),
        Problem::StillBlocked { count, .. } => t!(problem.still_blocked, count = count),
        Problem::NoFinalApproval => t!(problem.no_final_approval).into(),
        Problem::PhaseStarted { node } => t!(problem.phase_started, node = node),
        Problem::AlreadyCloning => t!(problem.already_cloning).into(),
        Problem::TooManyClones => t!(problem.too_many_clones).into(),
        Problem::NoClone => t!(problem.no_clone).into(),
        Problem::ClonedUnusable { path } => t!(problem.cloned_unusable, path = path),
        Problem::NotCloned { path } => t!(problem.not_cloned, path = path),
        Problem::CloneCancelled => t!(problem.clone_cancelled).into(),
        Problem::CloneSlow { minutes } => t!(problem.clone_slow, minutes = minutes),
        Problem::CloneFailed { repo, detail } => {
            t!(problem.clone_failed, repo = repo, detail = detail)
        }
        Problem::EmptyRepository { repo } => t!(problem.empty_repository, repo = repo),
        Problem::BadDestination => t!(problem.bad_destination).into(),
        Problem::TakenDestination { path } => t!(problem.taken_destination, path = path),
        Problem::CannotUse { path } => t!(problem.cannot_use, path = path),
        Problem::CannotWrite { path } => t!(problem.cannot_write, path = path),
        Problem::CannotCreate { path } => t!(problem.cannot_create, path = path),
        Problem::CannotRead { path } => t!(problem.cannot_read, path = path),
        Problem::CannotDelete { path } => t!(problem.cannot_delete, path = path),
        Problem::UnknownSshHost => t!(problem.unknown_ssh_host).into(),
        Problem::SshRefused => t!(problem.ssh_refused).into(),
        Problem::NoSshAccess { repo } => t!(problem.no_ssh_access, repo = repo),
        Problem::NoAccess { repo, ssh } => t!(problem.no_access, repo = repo, ssh = ssh),
        Problem::NoConnection => t!(problem.no_connection).into(),
        Problem::DiskFull => t!(problem.disk_full).into(),
        Problem::NotARepository => t!(problem.not_a_repository).into(),
        Problem::AddressWithToken => t!(problem.address_with_token).into(),
        Problem::OnlyGithub => t!(problem.only_github).into(),
        Problem::ProjectName { max } => t!(problem.project_name, max = max),
        Problem::SameProject { name } => t!(problem.same_project, name = name),
        Problem::TooManyProjects => t!(problem.too_many_projects).into(),
        Problem::BadDefaults => t!(problem.bad_defaults).into(),
        Problem::UnknownProject { project } => t!(problem.unknown_project, project = project),
        Problem::UnknownWorktree { worktree } => t!(problem.unknown_worktree, worktree = worktree),
        Problem::UnknownSession { session } => t!(problem.unknown_session, session = session),
        Problem::WorkBranch { branch } => t!(problem.work_branch, branch = branch),
        Problem::NoSessions { tool } => t!(problem.no_sessions, tool = tool.label()),
        Problem::TooManySessions => t!(problem.too_many_sessions).into(),
        Problem::TooManyArchived => t!(problem.too_many_archived).into(),
        Problem::NoMemory { free, needed } => t!(problem.no_memory, free = free, needed = needed),
        Problem::AgentClosing => t!(problem.agent_closing).into(),
        Problem::AgentStarting => t!(problem.agent_starting).into(),
        Problem::CommandChanged => t!(problem.command_changed).into(),
        Problem::AlreadyStarted => t!(problem.already_started).into(),
        Problem::NothingRunningHere => t!(problem.nothing_running_here).into(),
        Problem::NothingToPrepare => t!(problem.nothing_to_prepare).into(),
        Problem::NoFreePort => t!(problem.no_free_port).into(),
        Problem::NotWorking => t!(problem.not_working).into(),
        Problem::OtherAgent { tool } => t!(problem.other_agent, tool = tool.label()),
        Problem::EmptyTitle => t!(problem.empty_title).into(),
        Problem::AgentClosed => t!(problem.agent_closed).into(),
        Problem::StardustClosed => t!(problem.stardust_closed).into(),
        Problem::CannotPrepareSession => t!(problem.cannot_prepare_session).into(),
        Problem::CannotEmptySession => t!(problem.cannot_empty_session).into(),
        Problem::NotSaved => t!(problem.not_saved).into(),
        Problem::NotRetired { path } => t!(problem.not_retired, path = path),
        Problem::BranchesLeft { branches, path } => {
            t!(problem.branches_left, branches = branches, path = path)
        }
        Problem::StateSetAside { path, cause } => {
            t!(problem.state_set_aside, path = path, cause = failure(cause))
        }
        Problem::UnreadableJob { job, path, cause } => {
            t!(problem.unreadable_job, job = job, path = path, cause = failure(cause))
        }
        Problem::UnreadableWorktree { worktree } => {
            t!(problem.unreadable_worktree, worktree = worktree)
        }
        Problem::UnreadableSession { session } => t!(problem.unreadable_session, session = session),
        Problem::UnreadableProject => t!(problem.unreadable_project).into(),
        Problem::NewerState { format } => t!(problem.newer_state, format = format),
        Problem::CannotCopyState => t!(problem.cannot_copy_state).into(),
        Problem::CannotUpdateState { path } => t!(problem.cannot_update_state, path = path),
        Problem::WrongId => t!(problem.wrong_id).into(),
        Problem::BadPathText => t!(problem.bad_path_text).into(),
        Problem::MissingVariable { name } => t!(problem.missing_variable, name = name),
        Problem::PositiveInteger { name } => t!(problem.positive_integer, name = name),
        Problem::MissingPath { path } => t!(problem.missing_path, path = path),
        Problem::NotADirectory { path } => t!(problem.not_a_directory, path = path),
        Problem::ForeignOwner { path } => t!(problem.foreign_owner, path = path),
        Problem::NoIsolation => t!(problem.no_isolation).into(),
        Problem::SandboxNeedsAccount { tool } => {
            t!(problem.sandbox_needs_account, tool = tool.label())
        }
        Problem::SandboxNotYet { tool } => t!(problem.sandbox_not_yet, tool = tool.label()),
        Problem::NotPrivate { path } => t!(problem.not_private, path = path),
        Problem::OpenToOthers { path } => t!(problem.open_to_others, path = path),
        Problem::MustBePrivate { path } => t!(problem.must_be_private, path = path),
        Problem::NotASocket { path } => t!(problem.not_a_socket, path = path),
        Problem::AlreadyRunning => t!(problem.already_running).into(),
        Problem::NoAccount => t!(problem.no_account).into(),
        Problem::SignedOut { tool, command } => {
            t!(problem.signed_out, tool = tool.label(), command = command)
        }
        Problem::OpencodeSignedOut => t!(problem.opencode_signed_out).into(),
        Problem::OpencodeKeys => t!(problem.opencode_keys).into(),
        Problem::SessionExpired { tool } => t!(problem.session_expired, tool = tool.label()),
        Problem::CannotPrepareAccount => t!(problem.cannot_prepare_account).into(),
        Problem::AccountBusy { tool } => t!(problem.account_busy, tool = tool.label()),
        Problem::AccountAltered { path } => t!(problem.account_altered, path = path),
        Problem::CannotReadKey => t!(problem.cannot_read_key).into(),
        Problem::CannotSaveKey => t!(problem.cannot_save_key).into(),
        Problem::CannotRemoveKey => t!(problem.cannot_remove_key).into(),
        Problem::OwnKey { tool } => t!(problem.own_key, tool = tool.label()),
        Problem::BadKey => t!(problem.bad_key).into(),
        Problem::NotInstalled { tool } => t!(problem.not_installed, tool = tool.label()),
        Problem::OpencodeNeedsKey => t!(problem.opencode_needs_key).into(),
        Problem::DamagedAccount { path } => t!(problem.damaged_account, path = path),
        Problem::BadOpencodeAccount => t!(problem.bad_opencode_account).into(),
        Problem::ModelNeedsProvider => t!(problem.model_needs_provider).into(),
        Problem::SeveralProviders => t!(problem.several_providers).into(),
        Problem::NoProviderKey { provider } => t!(problem.no_provider_key, provider = provider),
        Problem::UnknownModel { tool } => t!(problem.unknown_model, tool = tool.label()),
        Problem::UsageLimit { tool } => t!(problem.usage_limit, tool = tool.label()),
        Problem::NoReplyInTime { tool } => t!(problem.no_reply_in_time, tool = tool.label()),
        Problem::TooMuchOutput => t!(problem.too_much_output).into(),
        Problem::NoModels { tool } => t!(problem.no_models, tool = tool.label()),
        Problem::NoUsage { tool } => t!(problem.no_usage, tool = tool.label()),
        Problem::UnreadableModels { tool } => t!(problem.unreadable_models, tool = tool.label()),
        Problem::CheckTimedOut => t!(problem.check_timed_out).into(),
        Problem::NotAnIssue { number } => t!(problem.not_an_issue, number = number),
        Problem::NotAPullRequest => t!(problem.not_a_pull_request).into(),
        Problem::UnexpectedGithub => t!(problem.unexpected_github).into(),
        Problem::SameBranch => t!(problem.same_branch).into(),
        Problem::NoTitle => t!(problem.no_title).into(),
        Problem::NoGithubBranch { branch } => t!(problem.no_github_branch, branch = branch),
        Problem::BehindGithub { branch } => t!(problem.behind_github, branch = branch),
        Problem::NotFromBase => t!(problem.not_from_base).into(),
        Problem::GithubBranchTaken { branch } => t!(problem.github_branch_taken, branch = branch),
        Problem::NoOrigin => t!(problem.no_origin).into(),
        Problem::OriginNotGithub => t!(problem.origin_not_github).into(),
        Problem::GithubSilent => t!(problem.github_silent).into(),
        Problem::NoGithubCli => t!(problem.no_github_cli).into(),
        Problem::GithubRefused { detail } => t!(problem.github_refused, detail = detail),
        Problem::Git { action, detail } => {
            t!(problem.git, action = doing(action), detail = detail)
        }
        Problem::NoGit => t!(problem.no_git).into(),
        Problem::GitSlow => t!(problem.git_slow).into(),
        Problem::GitOutput => t!(problem.git_output).into(),
        Problem::NotGit => t!(problem.not_git).into(),
        Problem::NoActiveBranch => t!(problem.no_active_branch).into(),
        Problem::TooManyNested => t!(problem.too_many_nested).into(),
        Problem::SquashMismatch => t!(problem.squash_mismatch).into(),
        Problem::BadRef { name } => t!(problem.bad_ref, name = name),
        Problem::BadWorktreePath { path } => t!(problem.bad_worktree_path, path = path),
        Problem::SharedObjects => t!(problem.shared_objects).into(),
        Problem::ForeignBranch { branch } => t!(problem.foreign_branch, branch = branch),
        Problem::NoBranch { branch } => t!(problem.no_branch, branch = branch),
        Problem::NodeIsBase => t!(problem.node_is_base).into(),
        Problem::BranchInUse { branch, path } => {
            t!(problem.branch_in_use, branch = branch, path = path)
        }
        Problem::NoWorktree => t!(problem.no_worktree).into(),
        Problem::IgnoredUnknown => t!(problem.ignored_unknown).into(),
        Problem::NestedRepository { path } => t!(problem.nested_repository, path = path),
        Problem::SpecialFile { path } => t!(problem.special_file, path = path),
        Problem::Submodule => t!(problem.submodule).into(),
        Problem::CannotClean => t!(problem.cannot_clean).into(),
        Problem::ForeignWorktree => t!(problem.foreign_worktree).into(),
        Problem::BigFiles { file_mb, total_mb } => {
            t!(problem.big_files, file_mb = file_mb, total_mb = total_mb)
        }
        Problem::BadTree => t!(problem.bad_tree).into(),
        Problem::BaseRewritten { branch, commit } => {
            t!(problem.base_rewritten, branch = branch, commit = commit)
        }
        Problem::BaseMoved { branch } => t!(problem.base_moved, branch = branch),
        Problem::HoldsRepository { path } => t!(problem.holds_repository, path = path),
        Problem::NotOurWorktree { path } => t!(problem.not_our_worktree, path = path),
        Problem::RebaseRunning { branch } => t!(problem.rebase_running, branch = branch),
        Problem::NoCheckout { branch } => t!(problem.no_checkout, branch = branch),
        Problem::GitBusy { path, state } => {
            t!(problem.git_busy, path = path, state = state)
        }
        Problem::DirtyCheckout { path, files } => {
            t!(problem.dirty_checkout, path = path, files = files)
        }
        Problem::MergeConflict { commit, files } => {
            t!(problem.merge_conflict, commit = commit, files = files)
        }
        Problem::FolderReplaced { path } => t!(problem.folder_replaced, path = path),
        Problem::MissingProgram { program, package } => {
            t!(problem.missing_program, program = program, package = package)
        }
        Problem::NoSystemd => t!(problem.no_systemd).into(),
        Problem::NoNetworks => t!(problem.no_networks).into(),
        Problem::BadRunName { name } => t!(problem.bad_run_name, name = name),
        Problem::SandboxFiles
        | Problem::SandboxFailed
        | Problem::SandboxDied
        | Problem::SandboxJob
            if cfg!(windows) =>
        {
            t!(problem.not_started).into()
        }
        Problem::SandboxFiles => t!(problem.sandbox_files).into(),
        Problem::SandboxProxy => t!(problem.sandbox_proxy).into(),
        Problem::SandboxProfile => t!(problem.sandbox_profile).into(),
        Problem::BadSandboxPath { path } => t!(problem.bad_sandbox_path, path = path),
        Problem::SandboxContainer => t!(problem.sandbox_container).into(),
        Problem::SandboxJob => t!(problem.sandbox_job).into(),
        Problem::SandboxAcl { path } => t!(problem.sandbox_acl, path = path),
        Problem::SandboxAclRevert { path } => t!(problem.sandbox_acl_revert, path = path),
        Problem::PublishUnavailable => t!(problem.publish_unavailable).into(),
        Problem::CannotOpenWorktree => t!(problem.cannot_open_worktree).into(),
        Problem::LinkedGitFile { path } => t!(problem.linked_git_file, path = path),
        Problem::BadGitFile => t!(problem.bad_git_file).into(),
        Problem::HoldsHome => t!(problem.holds_home).into(),
        Problem::HoldsRuntimeDir => t!(problem.holds_runtime_dir).into(),
        Problem::SandboxFailed => t!(problem.sandbox_failed).into(),
        Problem::SandboxDied => t!(problem.sandbox_died).into(),
        Problem::CannotStop => t!(problem.cannot_stop).into(),
        Problem::NoSystemctl => t!(problem.no_systemctl).into(),
        Problem::StillAlive { unit } => t!(problem.still_alive, unit = unit),
        Problem::OpencodeAccountOnly { provider } => {
            t!(problem.opencode_account_only, provider = provider)
        }
        Problem::ModeUnsupported { tool, mode, reason } => {
            t!(
                problem.mode_unsupported,
                tool = tool.label(),
                mode = permission_mode(*mode),
                reason = reason
            )
        }
        Problem::OpencodeNoAutomatic => t!(problem.opencode_no_automatic).into(),
        Problem::CodexNeedsAppServer => t!(problem.codex_needs_app_server).into(),
        Problem::PermissionDenied => t!(problem.permission_denied).into(),
        Problem::PermissionTimedOut => t!(problem.permission_timed_out).into(),
    }
}

pub fn permission_mode(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Sandbox => t!(permission.sandbox),
        PermissionMode::Ask => t!(permission.ask),
        PermissionMode::Automatic => t!(permission.automatic),
        PermissionMode::FullAccess => t!(permission.full_access),
    }
}

fn spec(error: &SpecError) -> String {
    match error {
        SpecError::BadNodeId(id) => t!(spec.bad_node_id, id = id.escape_debug()),
        SpecError::BadName => t!(spec.bad_name).into(),
        SpecError::BadBranch(branch) => t!(spec.bad_branch, branch = branch.escape_debug()),
        SpecError::RelativeRepo => t!(spec.relative_repo).into(),
        SpecError::NodeCount(count) => t!(spec.node_count, count = count),
        SpecError::DuplicateNode(node) => t!(spec.duplicate_node, node = node),
        SpecError::UnknownNode(node) => t!(spec.unknown_node, node = node),
        SpecError::DuplicateEdge(from, to) => t!(spec.duplicate_edge, from = from, to = to),
        SpecError::Cycle => t!(spec.cycle).into(),
        SpecError::EmptyWork(node) => t!(spec.empty_work, node = node),
        SpecError::TooManyFixes(node, max) => t!(spec.too_many_fixes, node = node, max = max),
        SpecError::BadEffort(effort) => t!(spec.bad_effort, effort = effort.escape_debug()),
        SpecError::EffortNeedsModel(tool) => t!(spec.effort_needs_model, tool = tool.label()),
        SpecError::BadModel(model) => t!(spec.bad_model, model = model.escape_debug()),
    }
}

fn status(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Queued => t!(phase.queued),
        NodeStatus::Running => t!(phase.running),
        NodeStatus::Checkpoint => t!(phase.checkpoint),
        NodeStatus::Verified => t!(phase.verified),
        NodeStatus::Failed => t!(phase.failed),
    }
}

fn transition(error: &TransitionError) -> String {
    match error {
        TransitionError::UnknownNode(node) => t!(transition.unknown_node, node = node),
        TransitionError::Invalid { node, status: now, action } => match action {
            Verb::Start => t!(transition.cannot_start, node = node, status = status(*now)),
            Verb::Approve => t!(transition.cannot_approve, node = node, status = status(*now)),
            Verb::Reject => t!(transition.cannot_reject, node = node, status = status(*now)),
            Verb::Retry => t!(transition.cannot_retry, node = node, status = status(*now)),
        },
        TransitionError::StaleAttempt => t!(transition.stale_attempt).into(),
        TransitionError::DownstreamRunning(node) => t!(transition.downstream_running, node = node),
        TransitionError::AlreadyDelivered => t!(transition.already_delivered).into(),
    }
}

fn worktree(error: &WorktreeError) -> String {
    match error {
        WorktreeError::Creating => t!(tree.creating),
        WorktreeError::Busy => t!(tree.busy),
        WorktreeError::Saving => t!(tree.saving),
        WorktreeError::Delivering => t!(tree.delivering),
        WorktreeError::Retiring => t!(tree.retiring),
        WorktreeError::NoFolder => t!(tree.no_folder),
        WorktreeError::NoChanges => t!(tree.no_changes),
        WorktreeError::Changed => t!(tree.changed),
        WorktreeError::InPlace => t!(tree.in_place),
        WorktreeError::Gone => t!(tree.gone),
        WorktreeError::Unsaved => t!(tree.unsaved),
        WorktreeError::OfJob(job) => return t!(tree.of_job, job = job),
    }
    .into()
}

fn refused(why: &Refused) -> String {
    match why {
        Refused::Unsupported => t!(refused.unsupported),
        Refused::Disconnected => t!(refused.disconnected),
        Refused::Closed => t!(refused.closed),
        Refused::UnknownStep(step) => return t!(problem.unknown_step, step = step),
        Refused::NotWorking => t!(refused.not_working),
        Refused::StillWorking => t!(refused.still_working),
        Refused::NotWaiting => t!(refused.not_waiting),
        Refused::CommitChanged => t!(refused.commit_changed),
    }
    .into()
}

fn rejected(why: &Rejected) -> String {
    match why {
        Rejected::BadMessage => t!(rejected.bad_message),
        Rejected::BadId => t!(rejected.bad_id),
        Rejected::BadText => t!(rejected.bad_text),
        Rejected::BadAmount => t!(rejected.bad_amount),
        Rejected::BadCommit => t!(rejected.bad_commit),
        Rejected::TooLong { max } => return t!(rejected.too_long, max = max),
        Rejected::TooMany { max } => return t!(rejected.too_many, max = max),
        Rejected::UnknownStep(step) => return t!(problem.unknown_step, step = step),
        Rejected::UnknownNeed(need) => return t!(rejected.unknown_need, need = need),
        Rejected::Cycle => t!(rejected.cycle),
        Rejected::Gap { expected } => return t!(rejected.gap, expected = expected),
        Rejected::OldAttempt => t!(transition.stale_attempt),
        Rejected::NotStarted => t!(rejected.not_started),
        Rejected::StillOpen => t!(rejected.still_open),
        Rejected::Ended => t!(rejected.ended),
        Rejected::Closed => t!(refused.closed),
        Rejected::Conflict => t!(rejected.conflict),
        Rejected::NotAllowed => t!(rejected.not_allowed),
        Rejected::NotLoaded => t!(rejected.not_loaded),
    }
    .into()
}

pub fn denied(why: &Denied) -> String {
    match why {
        Denied::Version { expected } => return t!(denied.version, expected = expected),
        Denied::BadMessage => t!(denied.bad_message),
        Denied::BadText => t!(denied.bad_text),
        Denied::BadKey => t!(denied.bad_key),
        Denied::Busy => t!(denied.busy),
        Denied::Closed => t!(denied.closed),
        Denied::TooLate => t!(denied.too_late),
        Denied::TooLong { max } => return t!(denied.too_long, max = max),
        Denied::TooMany { max } => return t!(denied.too_many, max = max),
        Denied::TooFast => t!(denied.too_fast),
        Denied::NotSaved => t!(denied.not_saved),
        Denied::Closing => t!(denied.closing),
    }
    .into()
}

fn doing(action: &Action) -> String {
    match action {
        Action::OpenRepository => t!(action.open_repository),
        Action::CheckTools => t!(action.check_tools),
        Action::ReadModels => t!(action.read_models),
        Action::ReadUsage => t!(action.read_usage),
        Action::ReadIssue => t!(action.read_issue),
        Action::ReadBaseBranch => t!(action.read_base_branch),
        Action::ReadBranches => t!(action.read_branches),
        Action::ReadDiff => t!(action.read_diff),
        Action::ReadCommit => t!(action.read_commit),
        Action::ReadSettings => t!(action.read_settings),
        Action::ReadOrigin => t!(action.read_origin),
        Action::PrepareWorktree => t!(action.prepare_worktree),
        Action::UpdateWorktree => t!(action.update_worktree),
        Action::RemoveWorktree => t!(action.remove_worktree),
        Action::RetireWorktree => t!(action.retire_worktree),
        Action::CompareCommits => t!(action.compare_commits),
        Action::SaveChanges => t!(action.save_changes),
        Action::Merge => t!(action.merge),
        Action::Squash => t!(action.squash),
        Action::CreateCommit => t!(action.create_commit),
        Action::CheckCheckout => t!(action.check_checkout),
        Action::OpenPullRequest => t!(action.open_pull_request),
        Action::PushBranch => t!(action.push_branch),
        Action::AskGithub => t!(action.ask_github),
        Action::UpdateBranch { branch } => return t!(action.update_branch, branch = branch),
        Action::FindCommit { commit } => return t!(action.find_commit, commit = commit),
        Action::UpdateCheckout { branch } => return t!(action.update_checkout, branch = branch),
        Action::Run { command } => return t!(action.run, command = command),
    }
    .into()
}

fn chosen(engine: &Engine) -> String {
    let model = engine.model.as_deref().unwrap_or(t!(notice.default_model));
    engine.effort.as_ref().map_or(model.into(), |effort| format!("{model} · {effort}"))
}

pub fn notice(notice: &Notice) -> String {
    match notice {
        Notice::Started { engine: Some(engine), attempt } => {
            let model = engine.model.as_deref().unwrap_or(t!(notice.default_model));
            t!(notice.started, tool = engine.backend.label(), model = model, attempt = attempt)
        }
        Notice::Started { engine: None, attempt } => {
            t!(notice.command_started, attempt = attempt)
        }
        Notice::PreparingReview { attempt } => t!(notice.preparing, attempt = attempt),
        Notice::Asks { question, more: 0 } => t!(notice.asks, question = question),
        Notice::Asks { question, more } => t!(notice.asks_more, question = question, more = more),
        Notice::JobLeftovers { job, left } => {
            let left = left.iter().map(failure).collect::<Vec<_>>().join("; ");
            t!(notice.job_leftovers, job = job, left = left)
        }
        Notice::Failed(problem) => failure(problem),
        Notice::JobCreated { name } => t!(notice.job_created, name = name),
        Notice::JobDiscarded { job, name } => t!(notice.job_discarded, job = job, name = name),
        Notice::Approved => t!(notice.approved).into(),
        Notice::Rejected { reason } => t!(notice.rejected, reason = reason),
        Notice::Answered { text } => t!(notice.answered, text = text),
        Notice::Directive { text } => text.clone(),
        Notice::Secured { attempts: 0 } => t!(notice.secured_alone).into(),
        Notice::Secured { attempts } => t!(notice.secured, n = attempts),
        Notice::Unsecured => t!(notice.unsecured).into(),
        Notice::Requeued => t!(notice.requeued).into(),
        Notice::Tool { tool, detail } => t!(notice.tool, tool = tool, detail = detail),
        Notice::ToolsSkipped => t!(notice.tools_skipped).into(),
        Notice::ToolsHidden => t!(notice.tools_hidden).into(),
        Notice::AwaitingApproval => t!(notice.awaiting_approval).into(),
        Notice::Skipped => t!(notice.skipped).into(),
        Notice::Finished => t!(notice.finished).into(),
        Notice::Stopped => t!(notice.stopped).into(),
        Notice::Running => t!(notice.running).into(),
        Notice::Paused => t!(notice.paused).into(),
        Notice::Cloned { path } => t!(notice.cloned, path = path),
        Notice::SessionOpened { title } => t!(notice.session_opened, title = title),
        Notice::SessionArchived => t!(notice.session_archived).into(),
        Notice::SessionRestored => t!(notice.session_restored).into(),
        Notice::ConversationDeleted { title } => t!(notice.conversation_deleted, title = title),
        Notice::TurnFailed => t!(notice.turn_failed).into(),
        Notice::NotPrepared => t!(notice.not_prepared).into(),
        Notice::LimitReached => t!(notice.limit_reached).into(),
        Notice::TurnStopped => t!(notice.turn_stopped).into(),
        Notice::AgentReplaced => t!(notice.agent_replaced).into(),
        Notice::ModelRefused { refused, kept } => {
            let tool = refused.backend.label();
            t!(notice.model_refused, tool = tool, refused = chosen(refused), kept = chosen(kept))
        }
        Notice::Merged { base, commit } => t!(notice.merged, base = base, commit = commit),
        Notice::PullRequest { url } => t!(notice.pull_request, url = url),
        Notice::PullRequestMerged { url } => t!(notice.pull_request_merged, url = url),
        Notice::PullRequestClosed { url } => t!(notice.pull_request_closed, url = url),
        Notice::PullRequestReopened { url } => t!(notice.pull_request_reopened, url = url),
        Notice::SandboxUnavailable { scope } => match scope {
            Scope::Default => t!(notice.sandbox_gone_default).into(),
            Scope::Project { name } => t!(notice.sandbox_gone_project, name = name),
            Scope::Session => t!(notice.sandbox_gone_session).into(),
            Scope::Workflow => t!(notice.sandbox_gone_workflow).into(),
        },
        Notice::Retired => t!(notice.retired).into(),
        Notice::RetiredKeepingBranch => t!(notice.retired_keeping_branch).into(),
        Notice::Text { text } => text.clone(),
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::Backend;

    use super::*;
    use crate::{Lang, lang::TURN, set_lang};

    #[test]
    fn the_help_names_every_agent() {
        let _turn = TURN.lock();
        for lang in [Lang::Es, Lang::En] {
            set_lang(lang);
            let run = t!(cli_run.unknown_tool, tool = "x");
            let login = t!(cli_login.unknown_tool, tool = "x");
            let (usage, note) = (t!(cli.usage), t!(settings.accounts_note));
            let line = |start: &str| usage.lines().find(|l| l.trim_start().starts_with(start));
            for backend in Backend::ALL {
                let (name, signs_in) = (backend.program(), backend.traits().signs_in);
                assert!(run.contains(name) && line("[--setup").unwrap().contains(name), "{name}");
                for text in [&login, line("login ").unwrap(), line("logout ").unwrap(), note] {
                    assert_eq!(text.contains(name), signs_in, "{name}: {text}");
                }
            }
        }
    }

    #[test]
    fn a_failure_reads_from_the_outside_in() {
        let _turn = TURN.lock();
        let slow = Problem::NoAnswer { action: Action::OpenRepository, secs: 30 };
        let error = Failure::from(slow).under(Problem::NotDelivered);
        let limit = Failure::other("429").under(Problem::UsageLimit { tool: Backend::Codex });
        set_lang(Lang::Es);
        let text = "no se pudo entregar: no se pudo abrir el repositorio: sin respuesta tras 30 s";
        assert_eq!(failure(&error), text);
        assert_eq!(failure(&limit), "Codex ha llegado a su límite de uso: 429");
        let old = Failure::from(Refused::CommitChanged);
        assert_eq!(failure(&old), "el contenido ha cambiado desde que lo viste");
        assert_eq!(
            failure(&Rejected::Gap { expected: 3 }.into()),
            "falta algo antes: se esperaba 3"
        );
        set_lang(Lang::En);
        assert_eq!(failure(&old), "the content has changed since you saw it");
        let text = "it could not be delivered: could not open the repository: no answer after 30 s";
        assert_eq!(failure(&error), text);
    }
}
