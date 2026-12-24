crate::catalog::catalog! {
    job {
        queued = "Pending";
        running = "Running";
        checkpoint = "To review";
        completed = "Finished";
        asks = "Question";
        failed = "Failed";
        stopped = "Stopped";
        decide = "Decide";
        review = "Review";
        repair = "Repair";
    }

    phase {
        queued = "Pending";
        running = "Running";
        checkpoint = "To review";
        verified = "Done";
        asks = "Question";
        rejected = "Rejected";
        failed = "Failed";
        stopped = "Stopped";
    }

    cli {
        usage = "\
Usage: stardust <command>

  list                               what needs you, and every job
  run --repo R --base B --name N (--task T | --issue N) [--check CMD]
      [--setup CMD] [--engine claude|codex|opencode|agy] [--model M] [--pr]
                                     starts a job: context → implement → gate →
                                     review → fixes → final gate → approval
                                     (with --issue, --name is optional; with --pr,
                                     approving opens a draft pull request)
  new <spec.json>                    creates a custom job
  answer JOB NODE TEXT               answers an agent's questions
  approve JOB NODE [--yes]           reviews and approves (delivers, if it is the last node)
  reject JOB NODE REASON
  retry JOB NODE
  cancel JOB                         stops whatever is running; you can retry it later
  discard JOB [--yes]                forgets the job and deletes its undelivered work
  log JOB NODE
  diff JOB NODE
  clone REPO [FOLDER] [--name N]     clones from GitHub (owner/repo or its URL) and creates
                                     the project; into ./repo by default
  backends                           available agent tools
  login claude|codex|agy [options]   signs in with the official program, which takes the
                                     options (with --api-key, uses an API key)
  logout claude|codex|agy            signs out
  events                             recent events, then new ones as they arrive
  pause | resume                     stops or resumes starting nodes
  shutdown                           shuts down the daemon
";
        done = "done";
        ready = "ready";
        confirm(question) = "{question} [y/N] ";
        yes = "y Y yes";
        bad_command = "invalid command";
        bad_job(job) = "invalid job: {job}";
        no_job(job) = "{job} does not exist";
        bad_spec = "invalid spec";
        cannot_read(file) = "cannot read {file}";
        unexpected_command = "unexpected command";
        unexpected_reply = "unexpected reply";
        unexpected_greeting = "unexpected greeting from stardustd";
        disconnected = "stardustd closed the connection";
        cannot_connect(path) = "cannot connect to stardustd at {path}";
        foreign_socket = "the socket belongs to another user";
        no_runtime_dir = "XDG_RUNTIME_DIR is not set";
        other_protocol(theirs, ours) = "stardustd uses protocol {theirs} and this client uses {ours}: shut it down with “stardust shutdown” and open it again";
        diff_cut = "the diff is too large and has been cut short";
    }

    cli_run {
        unknown_flag(flag) = "unknown option: {flag}";
        no_value(flag) = "{flag} needs a value";
        missing(flag) = "{flag} is missing";
        bad_issue = "--issue must be a number";
        task_or_issue = "pass either --task or --issue, but not both";
        no_check = "--check is missing, and the project has no check of its own";
        no_task = "the task is missing";
        cannot_open_repo = "cannot open --repo";
        unknown_tool(tool) = "unknown tool: {tool} (use claude, codex, opencode or agy)";
    }

    cli_login {
        unknown_tool(tool) = "unknown tool {tool}: use claude, codex or agy";
        key_prompt = "API key: ";
        key_saved = "Saved.";
        key_rejected = "Codex did not accept the key";
        no_input = "no input";
        notice(tool) = "\
You are signing in to {tool} for Stardust's agents, separately from any session you already use. {tool} stores it: Stardust does not read it.
The agents work with it: if you do not want them to have access to your account, use an API key with a spending limit.";
        done = "All set: you can go back to Stardust.";
        failed = "sign-in was not completed";
        logout_failed = "sign-out was not completed";
    }

    cli_clone {
        usage = "usage: stardust clone REPO [FOLDER] [--name N]";
        unknown_flag = "unknown option";
        downloading = "downloading";
        unpacking = "unpacking";
        writing = "writing files";
        done(project, folder) = "{project} in {folder}";
    }

    cli_list {
        running = "running";
        paused = "paused";
        summary(state, running, max, free, total) = "{state} · {running}/{max} nodes · {free} of {total} MB free";
        delivered(what) = "delivered: {what}";
        needs_you = "Waiting for you:";
        decide = "decide";
        review = "review";
        repair = "repair";
        diff(files, added, removed) = match files { 1 => "{files} file +{added} -{removed}", _ => "{files} files +{added} -{removed}" };
        usage(tokens, cost) = "{tokens} tokens, ${cost:.2}";
    }

    cli_event {
        spawn = "created";
        started = "started";
        tool = "action";
        handoff = "handoff";
        gate = "review";
        merged = "delivered";
        fault = "failure";
        retry = "retry";
        directive = "instruction";
        cancelled = "cancelled";
        system = "system";
    }

    cli_approve {
        not_waiting(node) = "{node} is not waiting for approval";
        no_commit = "the gate has no commit";
        changed = "the gate changed while it was being read; run the command again";
        diff(files, added, removed) = match files { 1 => "{files} file, +{added} -{removed}", _ => "{files} files, +{added} -{removed}" };
        files_missing = "the diff is too large: some files are missing from this list, and they may include binaries, links or executables; check them with git";
        full_diff(command) = "Full diff: {command}";
        merges(branch) = "Approving merges into {branch}, on this computer.";
        opens_pull_request(branch) = "Approving pushes the branch to GitHub and opens a draft pull request against {branch}, with the agents' summaries.";
        question = "Approve?";
        done = "approved";
        declined = "not approved";
        symlink = "symbolic link: check where it points";
        submodule = "submodule: its contents do not appear in the diff";
        new_executable = "new executable file";
        mode_change = "changes the file's permissions or type";
        binary = "binary: its contents do not appear in the diff";
    }

    cli_discard {
        stops(nodes) = "This stops what is running: {nodes}.";
        deletes(branches) = "Its worktrees, its local branches {branches}, its logs and its record are deleted for good.";
        keeps_delivered(what) = "What was already delivered is left alone: {what}";
        loses_work = "Its work has not been delivered: it will be lost.";
        question = "Discard?";
        done = "discarded";
        declined = "not discarded";
    }

    launch {
        closed_early(status, reason) = "stardustd closed while starting ({status}): {reason}";
        cannot_watch(error) = "cannot keep track of stardustd: {error}";
        cannot_start(path, error) = "cannot start {path}: {error}";
        no_terminal = "no terminal was found: copy the command and run it in yours";
        no_executable(error) = "cannot locate the executable: {error}";
        missing(path) = "cannot find {path}";
        no_details = "no further details";
        press_enter = "Press Enter to close. ";
    }

    link {
        too_large = "the request is too large";
        offline = "not connected to stardustd";
        silent = "stardustd is not responding";
        window_closed = "the window was closed";
        not_running = "stardustd is not running";
        bad_socket(error) = "cannot use the socket: {error}";
        open_folder(path) = "{path} is not a private folder of the user";
        not_a_socket(path) = "{path} is not a socket of the user";
        foreign_socket = "another user is serving the socket";
        no_greeting = "stardustd did not send its greeting";
        closed = "stardustd closed the connection";
        lost(error) = "lost the connection to stardustd: {error}";
        too_long = "message too long";
        unexpected_reply = "unexpected reply from stardustd";
        dropped = "the connection was lost";
    }

    warning {
        binary = "binary file, its contents cannot be reviewed here";
        symlink = "symbolic link";
        submodule = "submodule: points to code in another repository";
        new_executable = "new executable file";
        now_executable = "permissions change: it is now executable";
        permissions = "permissions change";
    }

    answer {
        placeholder = "Your answer…";
        sending = "Sending…";
        send = "Answer and continue";
        incomplete = "Some answers are missing.";
    }

    clone {
        source_hint = "owner/repository, or its URL";
        dest = "Destination folder";
        name_hint = "Leave it empty to use the repository's";
        source = "Repository";
        note = "Private ones use your git, SSH or gh session. Stardust never asks for or stores passwords.";
        start = "Clone and create";
        cancelling = "Cancelling…";
        connecting = "Connecting to GitHub…";
        downloading = "Downloading…";
        unpacking = "Unpacking…";
        writing = "Writing files…";
        title(name) = "Cloning {name}";
        background = "You can carry on with something else: we will let you know when it is done.";
    }

    folder {
        example = "~/projects/my-repo";
        not_absolute = "type the full path, starting with / or ~/";
        projects = "~/projects";
        choose = "Choose";
        choose_folder = "Choose folder";
        browse = "Choose…";
        picker_failed = "The folder picker could not be opened. Type the path instead.";
        missing = "this folder does not exist";
        not_a_repository = "it is not the root of a git repository";
    }

    common {
        name = "Name";
        cancel = "Cancel";
        keep = "Keep";
        close = "Close";
        retry = "Retry";
        sessions(n) = match n { 1 => "{n} session", _ => "{n} sessions" };
        files(n) = match n { 1 => "{n} file", _ => "{n} files" };
    }

    discard {
        sending = "Discarding…";
        remove = "Remove";
        ask = "Discard…";
        stops = "It will be stopped, and undelivered changes will be lost.";
        loses = "Undelivered changes will be lost.";
        confirm = "Discard the job";
    }

    events {
        title = "Events";
        shrink = "Shrink";
        grow = "Expand";
        none = "No events yet.";
    }

    nav {
        new_project = "New project";
        new_session = "New session";
        projects = "Projects";
        search_hint = "Search for a project, a session or an action…";
        settings = "Settings";
        resume = "Resume";
        needs_you = "Needs you";
        finished = "Finished";
        home = "Home";
        work = "Work";
        sessions = "Sessions";
        search = "Search";
        search_label = "Search for a project, a session or an action";
        pause = "Pause";
    }

    home {
        title = "What shall we build today?";
    }

    job_view {
        your_decision = "Your decision";
        will_merge(branch) = "it will be merged into {branch}";
        will_open_pull_request(branch) = "a draft PR will be opened against {branch}";
        directive_hint = "What it should take into account…";
        answer = "Answer";
        review = "Review the changes";
        choose_phase = "Choose the phase";
        continue_job = "Continue";
        retry_phase(phase) = "Retry “{phase}”";
        stop_ask = "Stop…";
        stop_loses = "The running phase will be lost.";
        keep_going = "Keep going";
        stop = "Stop the job";
        see_phases = "View the phases";
        graph = "Graph";
        back = "Back to Work";
        summary = "Summary";
        activity = "Activity";
        log = "Log";
        attempt_took(n, time) = "attempt {n} · {time}";
        now = "Now";
        result = "Result";
        agent = "Agent";
        command = "Command";
        fixes(agent, n) = "If it fails, {agent} fixes it and it runs again, up to {n} times.";
        not_started = "It has not started yet.";
        decide_delivery = "Look at the changes and decide whether to deliver them.";
        no_summary = "It left no summary.";
        needs_answers = "To go on, the agent needs you to decide:";
        why_rejected = "Why you rejected it";
        what_failed = "What went wrong";
        stopped_by_you = "You stopped it";
        stopped_note = "Nothing from this attempt is kept. When you continue, the phase starts again.";
        fix_note = "To fix it, choose the phase that has to change, give it an instruction and run it again.";
        tokens = "Tokens";
        cost = "Cost";
        commit = "Commit";
        directives = "Instructions for the next attempt";
        save_directive = "Save instruction";
        directive_note = "It does not interrupt the running attempt.";
        no_tools_yet = "The agent has not used any tools yet.";
        no_tools = "This phase does not use tools: check its log.";
        gone = "This job no longer exists.";
        repeat = "Repeat this phase";
        repeat_with_next(n) = match n { 1 => "Repeat this phase and the next one", _ => "Repeat this phase and the next {n}" };
        hidden_steps(n) = match n { 1 => "{n} earlier step is not shown", _ => "{n} earlier steps are not shown" };
        commit_copied = "Commit copied";
    }

    log {
        failed(error) = "The log could not be read: {error}";
        none = "This phase has no log yet.";
    }

    palette {
        home = "Go to Home";
        work = "Go to Work";
        events = "Show or hide events";
        graph = "View the job graph";
        pause = "Pause";
        project = "Project";
        session = "Session";
        job = "Job";
        none = "No matches.";
        help = "↑ ↓ to move · Enter to choose · Esc to close";
    }

    account {
        checking = "Checking…";
        ready_with_key = "Ready, with an API key";
        ready = "Ready";
        signed_out = "Not signed in";
        login = "Sign in";
        logout = "Sign out";
    }

    service {
        connecting = "Connecting…";
        outdated = "It is from an earlier version than the app. Restarting it stops the agents that are working";
        offline_because(reason) = "Offline: {reason}";
        name = "Service";
        stop_and_restart = "Stop and restart";
        restart = "Restart service";
        outdated_banner = "The app has been updated, but the service is still the earlier one. Restarting it stops the agents that are working; conversations are kept.";
        connecting_banner = "Connecting to stardustd…";
        offline_banner(reason) = "Offline: {reason}. Retrying; what you see may be out of date.";
        paused = "Paused";
        online = "Connected";
        connecting_short = "Connecting";
        needs_restart = "Restart needed";
        offline = "Offline";
        memory(free, total) = "Free RAM {free} of {total}";
        working(n) = "Agents working: {n}";
        idle = "Running, with no agents working";
        busy(n) = match n { 1 => "Running, with {n} agent working", _ => "Running, with {n} agents working" };
    }

    settings {
        accounts = "Agent accounts";
        accounts_note = "Each agent's official program opens in a terminal and keeps the session: Stardust does not read it. To use an API key, run stardust login claude --api-key (or codex, or agy).";
        service = "Background service";
        service_note = "Keeps sessions and agents running even when you close the window. Conversations are kept when it restarts.";
        language = "Language";
        language_note = "Automatic uses the system language. Agents get their instructions in Spanish and reply in the language you write to them in.";
        automatic = "Automatic";
        not_saved(error) = "The settings could not be saved: {error}";
    }

    changes {
        title = "Changes";
        too_many = "There are too many to show in full, so they cannot be delivered from here.";
        choose_phase = "Choose a phase to see its changes.";
        delivered = "Everything that was delivered";
        to_deliver = "Everything that would be delivered";
        of_phase = "What this phase changed";
        none_yet = "This phase has not delivered any changes yet.";
        loading = "Loading the changes…";
        failed(error) = "The changes could not be read: {error}";
        outdated = "The work has changed: what you saw can no longer be approved.";
        load_current = "Load the current changes";
        none = "No changes from the base.";
        missing = "… changes are missing here …";
    }

    project {
        folder = "Repository folder";
        name_hint = "Leave it empty to use the folder's";
        from_folder = "Folder on this computer";
        from_github = "Clone from GitHub";
        name = "Project name";
        setup_hint = "For example, pnpm install";
        check_hint = "For example, pnpm check";
        model_hint = "Model: leave empty for the default";
        needs_name = "The project needs a name";
        bad_defaults = "The model or one of the commands is not valid";
        last_used = "Last one used";
        agent = "Default agent";
        setup = "Setup";
        setup_note = "Command that prepares a job's worktree before it starts.";
        check = "Check";
        check_note = "Command a job must pass before it can be delivered.";
        save = "Save";
        creating = "Creating…";
        create = "Create project";
        preferences = "Preferences";
        remove = "Remove";
        no_sessions = "This project has no open sessions yet.";
        worktrees = "Worktrees";
        archived(n) = "Archived · {n}";
    }

    worktree {
        new_session = "New session here";
        retire = "Retire";
        discard = "Discard the changes";
        discard_warning(branch) = "The folder and the branch {branch} will be deleted, along with anything you have not delivered.";
        discard_confirm = "Discard";
        pending = "Not created";
        unsaved = "Not saved";
        free = "Free";
        busy = "In use";
        saving = "Saving";
        delivering = "Delivering";
        retiring = "Retiring";
        retired = "Retired";
    }

    session {
        placeholder = "Write a message…";
        more = "More options";
        same_worktree = "New session in this worktree";
        unarchive = "Restore from the archive";
        archive = "Archive the session";
        retire = "Retire the worktree and keep the branch";
        discard = "Discard the changes…";
        delete = "Delete the conversation…";
        delete_keeps(branch) = "The conversation will be deleted. The changes stay in the branch {branch}.";
        delete_confirm = "Delete";
        delete_warning = "The conversation will be deleted.";
        pull_request_merged = "Pull request merged";
        see_pull_request = "View the pull request";
        merge(branch) = "Merge into {branch}";
        open_pull_request = "Open pull request";
        stop = "Stop";
        send = "Send";
        reading = "Reading the session…";
        archived = "Archived";
        working = "Working";
        your_turn = "Your turn";
        stopped = "Stopped";
        shared(n) = match n { 1 => "Shared with another session", _ => "Shared with {n} other sessions" };
        branch_copied = "Branch copied";
        path_copied = "Worktree path copied";
    }

    turn {
        stopped = "Stopped";
        failed = "Failed";
        limit = "No usage left";
        done = "Finished";
    }

    tool {
        read = "Read";
        edit = "Edit";
        write = "Write";
        run = "Run";
        search = "Search";
        fetch = "Look up";
    }

    start {
        other_folder = "Another folder: ~/projects/my-repo";
        placeholder = "What do you want to do?";
        model_name = "Model name";
        default_model = "Default";
        copy = "Copy";
        no_project = "Without a project, in a folder";
        from_branch = "Start from branch";
        in_worktree = "Or continue in a worktree";
        branch_note = "The agent works in its own worktree. The branch and yours do not change until you merge.";
        not_ready(tool) = "{tool} is not ready yet";
        check_again = "Check again";
        reading_models = "Looking for its models…";
        models_failed(error) = "Its models could not be read: {error}";
        show_less = "Show less";
        show_more = "Show more";
        other_model = "Other…";
        use_model = "Use this model";
        choose_project = "Choose a project";
        branch = "Branch";
        opening = "Opening…";
        start = "Start";
        repository(error) = "Repository: {error}";
        bad_model = "Model: the name is not valid";
        not_remembered(error) = "The repository could not be remembered: {error}";
        order_copied = "Command copied";
    }

    work {
        needs_decision(phase) = "“{phase}” cannot go on until you decide.";
        see_context = "View the context";
        ready(files, delivery) = "Ready, with {files}. If you approve, {delivery}.";
        waits_approval(phase, files) = "“{phase}” is waiting for your approval, with {files}.";
        rejected = "You rejected it. Choose which phase to repeat, and with what instruction.";
        stopped(phase) = "You stopped it at “{phase}”. When you continue, that phase starts again.";
        see_detail = "View the details";
        failed(phase) = "“{phase}” failed.";
        failed_attempt(phase, n) = "“{phase}” failed on attempt {n}.";
        queued = "waiting for its turn";
        phases_done(done, total) = "{done} of {total} phases done";
        archived = "Archived";
        offline_note = "Something may need you and not show up until the connection is back.";
        nothing_but_paused = "Nothing needs you, but everything is paused";
        paused_note = "No phase will start until you resume from the top bar.";
        nothing = "Nothing needs you";
        nothing_note = "Whatever you have to decide, review or repair will show up here.";
        first_title = "Start your first session";
        first_note = "A session is a conversation with an agent about a repository. It works on an isolated copy: your branch does not change until you approve.";
        say = "Say what you want";
        say_note = "In your own words, correcting as you go.";
        watch = "The agent works in plain sight";
        watch_note = "You see what it reads, edits and runs, and you can stop it whenever you like.";
        decide = "You decide";
        decide_note = "You see every change before merging it or opening a draft PR.";
        start = "Start a session";
        pull_request_open(n, branch) = "PR #{n} open against {branch}";
        open_github = "Open on GitHub";
        merged(branch, commit) = "Merged into {branch} · {commit}";
        hidden(n) = "And {n} more: find them with Ctrl K.";
        changed_files(n) = match n { 1 => "{n} changed file", _ => "{n} changed files" };
        pull_request(n) = "PR #{n}";
    }

    review {
        reason_hint = "What needs to be fixed…";
        will_merge(branch, repo) = "It will be merged into the branch “{branch}” of {repo}.";
        will_open_pull_request(branch) = "A branch will be pushed to GitHub and a draft PR opened against “{branch}”.";
        will_continue = "The job will go on to the next phase; nothing is delivered yet.";
        needs_diff = "The changes in this commit have to be loaded before you can approve it.";
        offline = "Offline: cannot approve.";
        sent = "Approval sent; waiting for stardustd…";
        approving = "Approving…";
        approve_merge(branch) = "Approve and merge into {branch}";
        approve_pull_request = "Approve and open draft PR";
        approve = "Approve and continue";
        commit = "You are about to approve commit";
        reject_ask = "Reject…";
        back = "Back";
        reject = "Reject";
        warnings = "⚠ Some changes cannot be seen by reading the lines:";
        more_warnings(n) = "…and {n} more, marked in the list.";
        truncated = "The changes do not fit in full: not everything you would approve is shown here. Review the whole commit with git.";
        accept = "I have reviewed all of it";
        accepted = "I have reviewed all of it: checked";
        not_accepted = "I have reviewed all of it: not checked";
    }

    graph {
        not_started = "not started";
        attempt(n) = "attempt {n}";
        choose_job = "Choose a job to see its graph.";
        reset = "Reset";
        help = "Double-click a phase to open it";
    }

    event {
        spawn = "Created";
        started = "Started";
        tool = "Action";
        handoff = "Handoff";
        gate = "Review";
        merged = "Delivered";
        fault = "Failure";
        retry = "Retry";
        directive = "Instruction";
        cancelled = "Stopped";
        system = "System";
    }

    step {
        context = "Context";
        preflight = "Preflight";
        implement = "Implement";
        gate = "Gate";
        review = "Review";
        fixes = "Fixes";
        final_gate = "Final gate";
        approval = "Approval";
    }

    time {
        now = "just now";
        minutes(n) = "{n} min ago";
        hours(n) = "{n} h ago";
        days(n) = match n { 1 => "{n} day ago", _ => "{n} days ago" };
    }

    toast {
        dropped_while_sending = "The connection dropped while sending. Your message is still in the box; once back online, Stardust will check whether it arrived.";
        approved = "Approved";
        not_approved(error) = "Not approved: {error}";
        answered = "Answer sent: the phase goes back to the queue";
        not_answered(error) = "The answer was not sent: {error}";
        discarded = "Job discarded";
        not_discarded(error) = "Not discarded: {error}";
        unknown_agents(error) = "Cannot tell which agents are ready: {error}";
        not_sent(error) = "Not sent: {error}";
        unreadable_changes(error) = "The changes cannot be read: {error}";
        reading_branches = "Looking for branches…";
        project_saved = "Project saved";
        project_removed_keeping_sessions = "Project removed. Its sessions remain, without a project";
        project_removed = "Project removed. Its folder was not touched";
        merged = "Changes merged";
        pull_request_open = "Pull request opened";
        session_archived = "Session archived";
        session_restored = "Session restored";
        conversation_deleted = "Conversation deleted";
        retired_keeping_branch = "Worktree retired. Its changes stay in the branch";
        retired = "Worktree retired";
        changes_discarded = "Changes discarded";
        rejected = "Work rejected";
        requeued = "The phase goes back to the queue";
        job_stopped = "Job stopped";
        directive_saved = "Instruction saved for the next attempt";
        running = "Running";
        paused = "Paused: whatever is running will finish, but nothing new starts";
        cloned(project) = "Repository cloned: the project “{project}” is ready";
        clone_cancelled = "Clone cancelled";
        not_cloned(error) = "The repository was not cloned: {error}";
        clone_dropped = "the connection was lost while cloning\nIf stardustd is still running, it will finish on its own and the project will appear in the list.";
    }

    app {
        no_runtime_dir = "XDG_RUNTIME_DIR is not set";
        relative_runtime_dir = "XDG_RUNTIME_DIR must be an absolute path";
        no_window = "cannot open the window";
    }
}
