# Threat model

**What is protected:** the user's computer and credentials, their repository and the human decision at the gates.

**What is not trusted:** what an agent writes or runs, the content of the repository (it may carry prompt injection), the output of the processes and any other user of the computer.

**Windows has no sandbox yet** ([#253](https://github.com/termi7805/stardust/issues/253)). Sandbox mode is refused there, and what this page says of an AppContainer describes code that is kept to be studied and is not used. What does protect on Windows is in [its own section](#windows-without-a-sandbox).

**What is trusted:** the user, their programs outside the sandbox, and the installed binaries of `git`, `gh`, `bwrap`, `systemd`, `sandbox-exec`, the Windows AppContainer/Job Object runtime, and the agent tools.

| # | Risk | Required control |
| --- | --- | --- |
| 1 | An agent changes files outside its worktree | Linux: `bwrap` read-only system, writing only in the worktree and a private `/tmp`. macOS: Seatbelt (`sandbox-exec`) deny-by-default profile allowing writes only in the worktree, private run home/tmp, and kept session folders. Windows: per-run AppContainer with recorded/reverted minimal SID ACLs allowing writes only in the worktree, private run staging, and kept session folders |
| 2 | An agent reads the user's secrets (`~/.ssh`, tokens, other repos) | `$HOME`/`%USERPROFILE%` and the original checkout hidden; git settings without remotes or credentials in worktrees; an account for Stardust in each tool, separate from the one the person uses every day, or an API key; clean environment; no inherited descriptors (`close_fds` on Unix, `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` on Windows); kernel keyring blocked via seccomp on Linux, Keychain and `/private/var/folders` denied on macOS, Credential Manager isolated by AppContainer on Windows |
| 3 | An agent approves its own gate | `$XDG_RUNTIME_DIR` (Linux), `~/Library/Application Support/stardust` (macOS — with worktrees and kept session folders selectively granted while sockets, DB, lock, and other accounts remain denied), and `%LOCALAPPDATA%\stardust` (Windows) are inaccessible inside the sandbox |
| 4 | Persistence through `~/.claude` (hooks, settings) | Private settings for each attempt; the user's are never writable; on macOS and Windows `LiveAccount` shares only the tool's explicit credential/session paths (hard-linked files + live session folders + atomic-rename sync of that explicit list only), keeps `own` private, and protects `fixed` files and their writable parent directories against modification and rename |
| 5 | Git runs the agent's code outside the sandbox (hooks, tampered `.git`, `fsmonitor`) | `.git` is read-only in worktrees and protected against rename/delete/hard-link/case-variant tampering in checkouts (`file-write-unlink`/`file-link` + case-insensitive regexes on macOS; NTFS `DenyWrite`/`DenyDeleteRename`/`DenyDeleteChild` on Windows); the daemon uses explicit `--git-dir`/`--work-tree`, without hooks or fsmonitor. Operations that read the worktree run in an offline sandbox without `$HOME`, and nested repositories, new gitlinks, pipes, devices, and (on Windows) UNC paths and reparse points are rejected |
| 6 | Something other than what was reviewed is approved | The approval includes the commit that was seen, and exactly that one is delivered. Each diff states the commit it compares, and warns about binaries, links, submodules and permissions |
| 7 | The user's changes are lost when merging | Only on a clean checkout; otherwise, an error, and the gate stays open. The base of the job must still be in the branch, so that withdrawn commits do not come back |
| 8 | A process exhausts RAM, processes or disk | Linux: cgroups with memory (`MemoryMax`, `MemorySwapMax=0`) and process (`TasksMax`) limits. Windows: Job Object (`JOB_OBJECT_LIMIT_JOB_MEMORY`, `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`) plus Stardust's wall-clock timer. macOS: XNU ignores memory rlimits and `RLIMIT_NPROC` is per-UID (not used), so memory, task, and time limits are enforced by a ~150 ms watchdog polling the process tree (exposed clearly to the person; short spikes may briefly exceed the limit). Maximum time and caps on log/events apply on all three; git also uses a lock per repository |
| 9 | Orphan processes are left behind | Linux: own PID namespace + cgroup kill + `PR_SET_PDEATHSIG`. Windows: Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, assigned while suspended before the process runs. macOS: process group + host watchdog watching a private `0600` liveness FIFO from the daemon plus `STARDUST_RUN_TAG` environment discovery for detached processes (a detached child that explicitly clears its environment can still escape), plus boot-time and `lstart`-verified `cleanup_stale` on startup |
| 10 | Another user uses the socket | 0700 directory, 0600 socket and a check of the client's UID |
| 11 | A client exhausts the daemon's memory | Bounded lines, queues and responses |
| 12 | Injection through ids, branches or paths | Validation in `stardust-core`; separate arguments, never a shell |
| 13 | Deceptive text in the UI (ANSI, control characters, bidi) | Neutralized before it is shown |
| 14 | An agent controls the desktop or services of the computer through the local network | Linux: own network namespace (`pasta`), blocking host localhost, abstract sockets, LAN and VPNs. macOS: Seatbelt denies all direct outbound connections and external Unix sockets, allowing outbound TCP only to Stardust's local filtering proxy (HTTP CONNECT / SOCKS5), which resolves DNS on the host and blocks loopback, RFC1918, CGNAT, link-local, multicast, IPv4-mapped IPv6 and host interface IPs. Windows: AppContainer WFP blocks all networking when offline, and allows only `internetClient` when online (blocking host loopback, private LAN/VPN, and global named pipes) |
| 15 | A pull request publishes something that was not approved or carries harmful text | Nothing leaves before approval; a new branch, without `--force`, always a draft; a single commit with the approved tree, without the intermediate history; the base must already be on GitHub; mentions, closing keywords and hidden HTML disabled |
| 16 | Cloning a repository runs something, brings it from somewhere else or overwrites files | Only `owner/repo` from github.com, validated, over https or SSH and behind `--`; without submodules, hooks, templates or attributes of the repository (and therefore without filters). It is cloned into a temporary folder next to the destination, which can only replace an empty folder; if it fails, is cancelled or takes more than an hour, all the processes die and only what it created is deleted |
| 17 | Another program poses as a connected one, or changes its work | A 256-bit key per run, given only once; only its SHA-256 is kept, and it is compared in constant time. A run that does not exist and a wrong key give the same response |
| 18 | An external program touches what belongs to Stardust | A separate entrance, which does not understand the app's orders. A connection is a run: it cannot name another one. It does not accept projects, worktrees, commits or files |
| 19 | An external program exhausts the service or hides Stardust's own work | Limits of size, amount, pace and retention. In the state sent to the app, Stardust's own work goes first |
| 20 | Something from another program is approved in the belief that it is Stardust's | The origin and name of the program are always in sight, also in the notifications and on the approve button. Only what the program declares is offered, and its links only open if they are `https` |
| 21 | A Stardust agent enters as an external program | The socket is in the same private folder as the app's, which does not exist inside the sandbox |
| 22 | A command that the person did not write is run to prepare or start a project | Only the commands in the preferences of the project, which are kept in Stardust's data and only change through the app's socket: neither of them exists inside the sandbox. Nothing is read from the repository. To start or repeat, the app sends the text it is showing, and the daemon refuses if it is not exactly the saved one |
| 23 | What is started keeps running or stays open to the network | It runs in the sandbox, with its own PID namespace: stopping it, archiving or deleting the session, removing its worktree or closing the service ends every process. Its port is only open on `127.0.0.1`, and only its own; the output kept has a limit |
| 24 | An agent reads the person's terminal or writes in it, or what is shown there acts by itself | The terminal lives in the app and the daemon knows nothing about it: there is no order that opens, reads or writes one, and its devices do not exist inside the sandbox. What a program prints cannot touch the clipboard, open links or change titles, and its automatic replies are limited. A paste loses its control characters, and one of several lines asks first if the program would run them one by one |
| 25 | Prompts, answers or command lines of the person's Claude Code reach Stardust | `stardust hook` drops them before sending anything, unless the person chose to see the last prompt and answer. From a command line only the name of the script is used. The service drops them again when they are hidden |
| 26 | Turning on the view of Claude Code runs damages the person's `settings.json` | It is only written after confirming, by replacing the file at once. Everything else stays byte by byte. If the file is not understood or changed in the meantime, it is not touched |
| 27 | A program exhausts the service or pretends through `watch.sock` | One short line per connection and no answer, with limits of size, amount and time. What arrives is only shown: it starts, stops and approves nothing |

When cloning, `git` uses the authentication the user already has: their SSH key, their credential manager or the `gh` session. Stardust does not ask for, read, keep or log tokens, and it rejects addresses that carry one. Nothing can be left waiting for an answer: no terminal or windows, and SSH with `BatchMode`.

## Where a session works

A session works **in the person's folder and branch**, unless they choose a new worktree in the branch picker. Jobs always use worktrees of their own. The controls for risks 1, 2, 5, 6 and 7 hold in full in the worktrees; in the person's folder this changes:

- The agent writes directly to it. It can change or delete uncommitted changes, with no copy or gate beforehand. Stardust does not commit, merge, remove or delete anything there: at the end of the turn it only shows the differences from `HEAD`.
- It also sees what git ignores, such as a `.env`, and it has access to the Internet. The rest of `$HOME` stays hidden.
- `.git` is writable, so that it can commit and create worktrees. It can therefore rewrite or delete local branches and history. It has no credentials for the remotes.
- `config`, `config.worktree`, `hooks`, `modules` and other worktrees that already existed are read-only. So is `commondir`, which Stardust creates with `.` if it does not exist: without it, an agent could write it and make a simple `git status` by the person use other settings and run code. If any of them is a symbolic link, the session does not start.
- The agent can only create worktrees in `worktrees/agentes/<folder>`, inside Stardust's data. Stardust does not delete them.
- What the person runs later in that folder may have been written by the agent: scripts, a `Makefile`, hooks kept in the repository (`core.hooksPath`), settings included from it, nested repositories, a half-done rebase or a worktree created while the agent was working. For work that is not trusted, use a new worktree.
- Choosing another branch changes the folder with `git switch`, without hooks and without forcing: if it would overwrite changes, git refuses. It does not change while another agent is working in it.

If the sandbox is not available, the run **fails**: it is never silently downgraded to another mode.

## The Claude Code session of the computer

On macOS, without an account or a key of its own in Stardust, Claude Code runs with the session that the person already has. Stardust runs the official program, unmodified, and asks it with `claude auth status --json` whether the session is open. It never reads, copies or moves the session or its item of the Keychain, and `stardust logout` does not touch it.

| | Session in Stardust | Session of the computer |
| --- | --- | --- |
| Modes | All four. Sandbox by default | Ask by default. Sandbox is refused |
| What the agent can reach | In Sandbox, its project and the session of Stardust. Outside it, whatever the person can | Whatever the person can, including their own Claude Code session. In Ask, after they allow it |
| Settings of `~/.claude` | Not used | Not used: see below |
| Where conversations are kept | Stardust's data | `~/.claude/projects`, as in a terminal |

- **Ask stays Ask.** Claude Code would load the permission rules, hooks, `env` and `apiKeyHelper` of `~/.claude/settings.json`, and an allowed rule would skip the question. Stardust starts it with `--setting-sources=project,local`, so that only the settings of the project count, as with the other session. If the project is the home folder itself, its `.claude` is the person's, and then no settings are loaded. The instructions of `~/.claude/CLAUDE.md` and `~/.claude/rules` may still be read: they are text, not permissions. Policies set by an organization always apply.
- **No other way to pay.** The variables of the environment that start with `ANTHROPIC_`, `CLAUDE_CODE_OAUTH_` or `CLAUDE_CODE_USE_`, and `CLAUDE_CONFIG_DIR`, are removed, so that an API key does not replace the session.
- **What is written in the person's folders.** Stardust writes nothing. Claude Code writes what it writes in a terminal: its conversations, `~/.claude.json` and its copies, its caches and, when it renews the session, its item of the Keychain. Stardust asks it not to delete old conversations.

## Permission modes

Stardust defaults to **Sandbox** mode on Linux and macOS, and to **Ask** on Windows, where Sandbox is refused. On macOS, Claude Code is the exception while it uses [the session of the computer](#the-claude-code-session-of-the-computer). Existing sessions, projects and settings without a saved mode open in that default. On Windows, whatever was saved with Sandbox is changed to Ask, never to a more permissive mode, and the person is told. The person may choose a different mode in Settings (system default), per project, or per session/workflow — resolved by the daemon in the single order **session → project → system default**. Only the person can change the mode through the app socket: nothing in the repository, no agent and no external program (`external.sock`) can change it.

| Mode | Stardust sandbox | Who approves actions | What is protected | What is NOT protected |
| --- | --- | --- | --- | --- |
| **Sandbox** (default; not on Windows) | Yes | Nobody (full autonomy inside the sandbox) | Filesystem isolation (worktree + private staging only), `$HOME`/`%USERPROFILE%` and Stardust data/sockets hidden, host loopback/LAN/VPN blocked, kernel/watchdog limits, full process-tree kill | Everything inside the worktree and internet egress (see table above and `docs/design-sandboxes.md`) |
| **Ask** | No | The person, from Stardust (`Allow once`, `Allow for this session`, `Deny`) | Process-tree termination on stop/cancel, Stardust's own account isolated from the person's personal account, fail-closed denial on unknown requests / timeout / app closed, human gate before each action (including workflow commands and project setup) | The agent runs with the person's OS user permissions outside Stardust's sandbox: any approved action (or a bug/bypass in the agent itself) can read/write the person's home, SSH keys, Stardust sockets/data, and host loopback/LAN services |
| **Automatic** | No | The agent's own safety reviewer/classifier; uncertain actions are escalated to the person in Stardust | Same process-tree termination and Stardust account isolation as Ask; fail-closed denial when escalated requests time out or the app is closed | Same OS-level exposure as Ask; relies on the agent's own reviewer/classifier (and Codex's own `workspace-write` sandbox for Codex), not on Stardust's OS sandbox |
| **Full access** | No | Nobody | Process-tree termination on stop/cancel, Stardust account isolation (env overrides), Windows Job Object memory/process limits | No OS filesystem/network isolation and no per-action confirmation: the agent has full access to everything the person's user account can reach |

### Per-agent behavior and availability

If an agent or system does not support a mode, Stardust reports it as unavailable with the reason and refuses to start in that mode — it never silently substitutes another mode.

| Agent | Sandbox | Ask | Automatic | Full access |
| --- | --- | --- | --- | --- |
| **Claude Code** | `--permission-mode=bypassPermissions` inside Stardust sandbox | `--permission-mode=default --permission-prompt-tool=stdio` (`control_request` `can_use_tool`) | `--permission-mode=auto --permission-prompt-tool=stdio` (classifier reviews; escalations via `can_use_tool`) | `--permission-mode=bypassPermissions` outside sandbox |
| **Codex** | `codex exec --dangerously-bypass-approvals-and-sandbox` inside Stardust sandbox | `codex app-server` (`approvalPolicy: "on-request"`, `approvalsReviewer: "user"`, `sandbox: "workspace-write"`) | `codex app-server` (`approvalPolicy: "on-request"`, `approvalsReviewer: "guardian_subagent"`, `sandbox: "workspace-write"`) | `codex exec --dangerously-bypass-approvals-and-sandbox` outside sandbox |
| **OpenCode** | `opencode run --auto` inside Stardust sandbox | `opencode acp` with `opencode.json` `"permission": { "*": "ask" }` (ACP `session/request_permission`) | **Unavailable**: OpenCode has no built-in automatic permission classifier | `opencode run --auto` with `"permission": { "*": "allow" }` outside sandbox |
| **Antigravity (`agy`)** | `agy acp --dangerously-skip-permissions` inside Stardust sandbox | `agy acp --mode=accept-edits` (ACP `session/request_permission`) | `agy acp --mode=auto` (ACP `session/request_permission` on escalations) | `agy acp --dangerously-skip-permissions` outside sandbox |

### Windows without a sandbox

Agents, workflow commands and the commands of a project run as the person. What is still enforced:

- **Process tree, memory, processes and time.** Every run is in a Job Object: closing it ends the whole tree, and it has memory and process limits and a maximum time.
- **Environment and accounts.** Provider keys of the person are removed, and each agent uses the account it has in Stardust. Logs are cut at their usual size.
- **Git in the worktrees.** Stardust reads folders written by an agent with the person's permissions, so each of those commands uses a Git folder of its own, outside the worktree, and none of the settings of the person, the system or the worktree. Hooks, `fsmonitor`, filters, `textconv`, external diffs, merge programs, credentials, remote protocols and the download of missing objects are off. Nested repositories, submodule changes and junctions are refused, and symbolic links are saved as links, without following them. `runtime/src/git/tests.rs` tries each of these against a malicious repository.

What is **not** protected, unlike in Sandbox mode:

- An agent can read and change anything the person can: other projects, `~/.ssh`, saved passwords, and the data and sockets of Stardust, so it could approve its own work. In Ask, the barrier is the person's answer and the agent's own honesty in asking.
- It can reach the local network and the services of the computer.
- It can change the `.git` of the project, and what is left there runs later if the person uses Git in that folder.
- A workflow step meant to only read is told so, but nothing prevents it from writing.
- A partial clone whose objects are missing cannot be saved or compared: Stardust does not download them.

### Controls outside the sandbox (Linux, macOS, Windows)

- **Process tree termination:**
  - **Linux & macOS:** each run starts in its own process group (`process_group(0)`) with a unique `STARDUST_RUN_TAG`. Stopping, cancelling, or finishing sends `SIGTERM` then `SIGKILL` to the process group and to any detached (`setsid`) descendants still carrying `STARDUST_RUN_TAG` (via `/proc/*/environ` on Linux, `ps -Eww` on macOS). A detached descendant that explicitly clears its environment can still escape, same as on macOS in Sandbox mode.
  - **Windows:** each run is assigned while suspended (`CREATE_SUSPENDED`) to a Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JOB_OBJECT_LIMIT_JOB_MEMORY`, and `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` (without AppContainer or ACL changes). Each job has a name, which the Monitor of the window uses to read what the agents spend. Stopping the session or the daemon dying terminates the entire tree atomically in the kernel.
- **Limits outside the sandbox:** wall-clock timeout applies on all three systems (pausing while waiting for a human permission decision so waiting does not count as a failure). On Windows, memory and active-process limits remain kernel-enforced via the Job Object; on Linux and macOS, no OS memory/process cap is enforced outside Sandbox mode.
- **Credentials outside the sandbox:** Stardust strips ambient provider API keys (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`, `GEMINI_API_KEY`) from the child environment and points each agent to Stardust's own staged account/key instead of the person's personal account:
  - **Claude Code:** `CLAUDE_CONFIG_DIR` and `ANTHROPIC_CONFIG_DIR` point to the staged Stardust account (`LiveAccount` syncs only credential files); real `$HOME`/`%USERPROFILE%` stays intact for user toolchains.
  - On macOS, Claude Code keeps its session in the Keychain. When the Keychain rejects the write, [it keeps it](https://code.claude.com/docs/en/authentication#credential-management) in `.credentials.json`, with mode `0600`, inside `CLAUDE_CONFIG_DIR`. Stardust uses that so that the session stays in its own folder, as on Linux: it puts a small script with that name first in the `PATH` of Claude Code only: when it signs in or out, in the sandbox and outside it. It answers "not found" to what is named `Claude Code`, refuses to save it, and passes everything else to `/usr/bin/security`. It is written again before each use, and in the sandbox the agent cannot change it. The commands that Claude Code runs inherit that `PATH`, so they do not see the person's own Claude Code session through `security` either; the person's terminals, the commands of a project and the other agents do not get the script. It is not a barrier: outside the sandbox, a command can call `/usr/bin/security` by its path.
  - **Codex:** `CODEX_HOME` points to the staged Stardust account (`LiveAccount` syncs `auth.json`); real `$HOME`/`%USERPROFILE%` stays intact.
  - **OpenCode:** `XDG_CONFIG_HOME` and `XDG_DATA_HOME` point to the staged Stardust config and API key; real `$HOME`/`%USERPROFILE%` stays intact.
  - **Antigravity (`agy`):** `agy` has no separate config-directory variable for its OAuth token file storage, so Stardust sets `HOME` (and `USERPROFILE` on Windows) to the staged session home with `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` so it uses Stardust's account rather than the person's `~/.gemini`.
  - Note: because there is no OS sandbox in Ask / Automatic / Full access modes, a process running outside the sandbox *can* still access the person's real home directory if it reads paths directly or is approved to run arbitrary commands.
- **Fail-closed approvals:** unknown permission requests, malformed payloads, timeouts (5 minutes), session cancellation, or closing the app (zero subscribers connected to the daemon) always result in **Deny**, never approval.

## Preparing and starting a project

The commands are the person's, but what they run may not be: `pnpm dev` runs what `package.json` says, and an agent may have changed it. That is why, on Linux and macOS, they run in the same sandbox as the agents and the checks of a job, with the same limits of memory and processes, and not with the permissions of the person. In exchange, what is started does not see the services of the computer (a database, Docker) or the rest of `$HOME`, and it has no terminal. It has no time limit: it runs until it is stopped.

- Only new worktrees are prepared, once. A session in the person's folder is not.
- If the preparation fails, the agent does not start until the person tries again, goes on anyway or stops the session.
- The port is on the computer's `127.0.0.1`: any program of the computer can connect to it while the project runs, also those of other users.
- On macOS, Seatbelt restricts the process to binding and accepting inbound connections only on its published localhost port while keeping all other outbound loopback ports blocked; stopping the task or daemon kills the process tree via the watchdog.
- On Windows these commands run as the person, without a sandbox, and the app says so next to them. In Ask, each one waits for the person. They stay in a Job Object, so stopping the task or the service ends all their processes, and the project listens on the port it is given in `PORT`, on the addresses it chooses: nothing limits it to `127.0.0.1`.

## The person's terminal

The terminal of the bottom panel is **the person's**, and the panel says so: their shell, with their permissions, their environment and their `$HOME`, without the sandbox. It is meant for what the sandbox does not allow, such as `git push` or a database of the computer.

- It opens in the folder of the session, where an agent may have written. Running something from there (a script, `make`, `npm test`) runs it with the permissions of the person, the same as in any other terminal. To run the project with the sandbox, use its Start button.
- In a worktree of Stardust the agent cannot change `.git`, so a prompt that calls `git` does not run anything of its own. In the person's own folder, [the same warnings](#where-a-session-works) apply. Shell extensions that run what they find in a folder (`direnv` and similar) follow their own rules.
- Closing a terminal, archiving its session, removing its worktree or closing the app asks first if something is running, and then ends the shell, its descendants and whatever shares its terminal, by force if needed. A program that leaves on purpose (`tmux`, a container, something started with `setsid` that is already on its own) stays, as in any other terminal. If the app dies suddenly, the system hangs up the terminals, and what ignores that signal also stays.
- It keeps the last 5000 lines of each terminal, only in memory. Nothing is saved or logged.
- With a project inside WSL, on Windows, the terminal runs inside that distribution. Stardust does not see what runs there, so it always asks before closing it.

## Reviewing with Stardome

Stardome is a separate, optional program that the person installs, [from the app](#installing-stardome) or on their own. The app, or the service in the security phase of a workflow, runs it, outside the sandbox, on what an agent has written, and shows its answer. It is a help and **never a guarantee**: no findings does not mean that the code is secure.

- **What is compared.** In a worktree, everything since the commit it was created from. In the person's folder, everything since the commit where the first turn of the session found it. That commit is kept by the app and not read from the branch again, so an agent that commits does not hide its changes, nor makes its own `stardome.toml` or dismissals count: Stardome takes both from that commit, and reports as a finding that they have been changed.
- **Which rules.** The ones of the project, then the default ones of the person, which Stardome keeps in their configuration folder. Agents do not see that folder in the sandbox, so they cannot lower them. If either asks for less, Stardome says so in the result.
- **Whose changes they are.** The app notes the content of the changed files when a turn starts and when it ends. In the person's folder, or in a worktree used by several sessions, only the files that changed during the turns of the session are shown. If someone else had changed one of them too, it says so. It cannot tell who wrote what while the agent is working, or apart by line within a file. If it did not see the turn start, it says that it does not know what was there before.
- **What waits for approval.** The changes that a workflow leaves for approval are reviewed in the folder of the phase, against the commit the job started from, and only if the folder holds exactly the commit that would be approved. Otherwise Changes says that they have not been reviewed.
- **The security phase of a workflow.** It is optional: it is added to each job, or left on for new ones, for all the projects or for each one. That choice is kept by the service, not in the repository, so an agent cannot turn it off from its branch. The service runs Stardome, also outside the sandbox, on everything the job would deliver, against the commit it started from. Only what blocks, as explained below, is sent to an agent to be fixed, in the sandbox and with the limit of attempts that the person chose; then the check of the workflow runs and Stardome reviews again. If a fix fails, what was found and the fixes made before it are kept, and the person decides: repeat the phase from there, go on with what is pending, or reject it. What each fix was asked can be read in the phase, `stardust approve` lists what is pending, and a phase that went on with something pending is shown as unresolved. It stops and asks if something still blocks, if a fix changes nothing, or if the review is not complete, fails or cannot start: it never takes that for a clean result. The person can repeat it or go on, and what is pending stays in the final approval and in the pull request.
- **When it blocks.** Findings only warn by default. They block if Stardome marks them as blocking and somebody has chosen the rules: the rules file of the project, as it was in the commit compared against, or the default settings of the person. Even then it is not a lock: Changes says what prevents approving or delivering, and the person can go on by confirming.
- **Dismissing.** It asks for a reason, which Stardome writes in the project, and it only counts once it reaches the base branch. In Changes it is offered for sessions, not for what waits for approval, whose folder is not kept.
- **Asking for a fix.** The app only writes the request in the message box: nothing is sent, or spends quota, until the person does it. It says the file, the line, the reason and the fix, never the line of code. The names and texts go in a block that they cannot close, marked as data, because a rule or a file name of the project could try to give orders to the agent. That lowers the risk, but an agent could still follow them.
- **What counts as solved.** Stardome compares each review of a session with the one before. A finding that no longer shows up because it was silenced or dismissed, its rule was turned off, its test was deleted or its file could not be reviewed is shown as not confirmed, with the reason. Solved means that Stardome no longer finds it, not that it is well fixed. A review that fails does not count as the one before. With a Stardome that does not know how to compare, only the findings are shown.
- **Which program.** The first `stardome` in the `PATH` of the app, or in `~/.local/bin` or `~/.cargo/bin`, that is not inside the folder under review, also through links.
- **Limits.** One review at a time and with low priority, five minutes, 8 MB of answer and 2000 findings; on Linux also 2 GB of memory for each process. A new turn, archiving or deleting the session, or closing the app ends the review and its processes. If the app dies suddenly, a running review ends by itself.
- **The answer is not trusted.** Its text is cleaned and cut, and paths outside the project are dropped.
- **What is kept.** The last result of each session, in Stardust's state folder, until the session is deleted. Stardome never includes the secrets it finds.
- **The history.** It is off by default and Stardome keeps it, outside the projects: which rules fail, how many times, on what date and with which agent and model, never code, secrets or file names. Stardust only says who made a change when its own record shows that nobody else touched it; otherwise it says nothing. In the security phase of a workflow, the first review counts for the agent that wrote the changes and each later one for the agent of the last fix; if an order, and not only an agent, changed files before the phase, it says nothing.
- **Modules of the person.** A module is a program that Stardome runs, so approving one is letting code run. Stardome keeps the approvals, outside the projects, and Stardust only shows what it says: the command, each file as it is approved, what it reads and which sites it reaches. Approving is possible once every file has been opened, and takes a second confirmation in another place. What cannot be shown, because it is not text or is too large, has to be accepted by itself. If anything changes meanwhile, the review starts again.
- **Agents do not approve modules.** They run with `STARDOME_AGENT=1`, and then Stardome refuses to approve, to withdraw or to bring modules. In the sandbox they do not see the approvals either. The mark is a brake and **not a guarantee**: whatever runs as the person, outside the sandbox, can remove it.
- **Guidelines for the agents.** They come from a fixed list of Stardome. Stardust shows the exact text and files first and only writes after the person accepts exactly that. It never commits them.
- **What stays out.** Files ignored by Git, except the settings of agents. In the person's folder `.git` is writable, so an agent can make Git ignore more files: the app says so if `.git/info/exclude` changes during a turn. Worktrees that an agent creates by itself are not reviewed.

### Installing Stardome

The app can download it from **Settings > Security**. It connects only when the person presses **Install**, **Check for updates** or one of the buttons that follow.

- **Where it connects.** Only over HTTPS, to `api.github.com` and to the releases of `termi7805/stardome` in `github.com`. GitHub sends downloads on to its own file servers, `release-assets.githubusercontent.com` or `objects.githubusercontent.com`: any other address stops the download. The addresses are fixed in the program, and no setting or variable changes them. The proxy and the certificates set in the computer do count. GitHub sees the internet address of the person, as with any download.
- **What is checked.** The size that GitHub announces, with limits of size and time, and the SHA-256 sum against the `SHA256SUMS` file of that same version. If the sum is missing or does not match, what was downloaded is deleted without being run or made executable.
- **What the sum does not prove.** It shows that the file arrived whole and is the one in the release, **not who made it**. The sum and the program come from the same place, and neither is signed: whoever could publish in that repository could change both.
- **Replacing.** The new version is prepared in a folder of its own, next to the one in use. Once checked, it is asked for its version, and it takes the place of the earlier one only if this Stardust understands it. If anything fails, the earlier one stays. Windows does not let a program in use be overwritten, so it is set aside first and put back if the change fails.
- **Warnings of the system.** macOS and Windows mark what a browser downloads, and `curl` does not, so neither of them should ask before running it. Stardust does not remove any mark.
- **Who can change it.** Agents in the sandbox do not see the folder where it is kept. A program that runs as the person outside the sandbox, such as an agent with full access, can change it, like any other of their programs.

## External programs

A program on the computer can show its work and receive what the person asks for. The protocol and its limits are in [external.md](./external.md). What it tells is not trusted: it chooses its own name, and Stardust does not check that the name is true or that the program does what it says.

**Stardust's agents cannot reach this entrance:**

- On Linux, `bwrap` does not mount `$XDG_RUNTIME_DIR`, so the socket does not exist inside, and the sandbox refuses to start if any folder it has to mount contains it. `an_agent_cannot_use_this_entrance` (`daemon/tests/externals.rs`) checks it, with the same program that does get in from outside.
- On macOS, Seatbelt denies `~/Library/Application Support/stardust` (both filesystem and Unix sockets), and the sandbox refuses to start if the repository or worktree contains the runtime or accounts directory.
- On Windows, without a sandbox, nothing keeps an agent from `stardust.sock`, `external.sock` and `watch.sock`: it runs as the person.
- The macOS behavioral test suite (`runtime/tests/sandbox_macos.rs`) mirrors the Linux one and must be verified on a real Mac. In the Windows one (`runtime/tests/sandbox_windows.rs`), the tests that need the sandbox are ignored until there is one ([#253](https://github.com/termi7805/stardust/issues/253)); those of the Job Object, the limits, the environment and the accounts run. See the [open limitations](./design-sandboxes.md#known-open-limitations--real-machine-verification-status).

**Out of scope:** a malicious program that already runs as the same person. It can open runs with any name, and also use the app's socket or read their files. The key separates connectors from each other, not from the person. On Linux and macOS the client's UID is also checked; on Windows only the permissions of the profile folder protect it.

## How each tool is used

Stardust always runs the official program, unmodified, through the interface that the provider documents for other programs. It never calls a provider's API with the person's session.

| Tool | Interface | Terms, consulted on 2026-12-24 |
| --- | --- | --- |
| Claude Code | Headless: `claude --print` with `stream-json` | [Anthropic](https://code.claude.com/docs/en/legal-and-compliance) does not allow another program to offer the Claude.ai login, nor to collect, keep or broker credentials. It does not prevent the person from signing in with their subscription in the unmodified program. For third-party products it asks for an API key |
| Codex | Headless: `codex exec --json` | [OpenAI](https://learn.chatgpt.com/docs/non-interactive-mode) documents that it reuses the saved session and recommends an API key for automation. It does not mention third-party desktop applications |
| OpenCode | Headless: `opencode run --format=json` | Only with API keys |
| Antigravity | [ACP](https://agentclientprotocol.com): `agy acp` | [Google](https://antigravity.google/terms) allows the unmodified program to be used from another interface through ACP. It forbids using its tokens outside it and using it as a mere proxy to the model |

`agy` also signs in with its ACP method for terminals (`agy acp --login`), and Stardust confirms it with `agy login --status`. `agy acp` is not run on that account outside the sandbox: it turns `plugins` and `skills` into links, and Stardust rejects them.

In ACP, `agy` tells the failures of the API as a message that starts with `⚠` and considers the turn good. Stardust treats a turn that ends that way as an error.

### Available usage

The usage of each account is asked of the official program, in the sandbox and without reading its tokens. Claude Code and Codex are queried when a session opens and when a turn ends, every five minutes at most. Antigravity, through ACP, only when the usage panel opens or refresh is pressed: never periodically.

## Risks accepted in the prototype

- Agents have access to the Internet over IPv4, because the tools need it and the commands download dependencies. They can send out the content of their worktree and the session of the tool that runs them.
- Each session keeps its conversation in `sesiones/<N>`, inside Stardust's data, so that it can be resumed. The agent can read and write that folder, but not those of other sessions. It is deleted when the conversation is deleted.
- **Accounts.** Several providers forbid another program to read, copy or keep their session tokens, so Stardust does not. `stardust login` runs the official program, unmodified, which signs in and keeps and renews the session itself in `cuentas/<tool>`, inside Stardust's data. That folder is mounted in the sandbox. The app's login window runs that same command in a pseudoterminal (on Windows, a pseudoconsole): it shows the address and the code that the program gives, opens in the browser only https pages of the provider and, if the person pastes a code, passes it to the program's input without keeping or logging it. Cancelling ends the program and what it started; on Windows, not the browser it may have opened. When it ends, and when showing the available agents, Stardust asks the official program itself whether the session is still open; it does not look at the content of its files. In exchange:
  - The agent has the whole session within reach, including what is used to renew it. If it leaked it, it would be valid until closed with `stardust logout`. It does not affect the session that the person uses outside Stardust.
  - The agents of the same tool share that folder so that they take turns to renew the session. What is known to be able to influence another agent is covered: settings, instructions, hooks, plugins, commands and conversations. Other state files of the tool are shared, and a new version may add more.
- With an API key no account is mounted (except in Codex, which keeps the key in its own), but the agent receives the whole key, which does not expire by itself. The log of the jobs warns about it. A key of its own for Stardust, with a spending limit, is advisable.
- OpenCode is only used with API keys: of the sessions of other services it may have saved, only the type is looked at; their tokens are discarded on reading and are neither used nor copied.
- The intermediate history of a job stays in the local branches of its nodes until they are deleted.
- Agents read the whole git history: a secret that was ever committed, or kept in a stash, can be recovered.
- Several sessions can use the same worktree at once if the person asks for it. Their agents see, and can overwrite, each other's changes: the isolation is between worktrees, not between the agents of one.
- The phases of a job share a worktree so that dependencies are not reinstalled. The ones that only read (Context and Review) get it read-only. Any other agent can alter files ignored by git, such as `node_modules`, and fake a gate without it showing in the diff. **A green gate is a help, not a guarantee**: that is what the CI of the pull request is for.
- When the review states that it found nothing critical, Fixes and the final gate are skipped, and the approval says so. A misled review could state it wrongly, just as it could keep a finding quiet: the person still decides.
- The text of an issue or of the repository itself can give instructions to the agents: the sandbox limits the damage, but does not prevent it inside the worktree.
- There is no disk quota: an agent can fill the disk from its worktree.
- Git attributes are ignored, so Git LFS does not work. In a repository cloned from Stardust its files are left as pointers; `git lfs pull` downloads them.
- There is no size limit when cloning: a huge repository can fill the disk. The progress is shown and it can be cancelled.
- If the daemon dies suddenly while cloning, a `.stardust-*` folder may be left next to the destination.
- They share the kernel with the user: `bwrap` does not protect from kernel vulnerabilities.
- The merged code is later run with the user's permissions: the review at the gate is the last barrier.
