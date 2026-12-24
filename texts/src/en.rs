crate::catalog::catalog! {
    job {
        queued = "Pending";
        running = "Running";
        checkpoint = "To review";
        completed = "Finished";
        asks = "Question";
        failed = "Failed";
    }

    phase {
        queued = "Pending";
        running = "Running";
        checkpoint = "To review";
        verified = "Done";
        asks = "Question";
        rejected = "Rejected";
        failed = "Failed";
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
}
