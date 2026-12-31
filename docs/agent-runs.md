# Seeing the agent runs of other programs

Stardust can show the Claude Code, Codex, Antigravity and OpenCode runs that start outside it: a script that launches several `claude -p`, `codex exec`, `agy -p` or `opencode run` at once, a scheduled task or a session in your terminal. It only looks. It cannot stop them or answer them.

It is off until you turn it on in **Settings → Agents in other programs**. Each agent has its own switch.

## What turning it on does

It adds hooks to the configuration of that agent. Settings shows the exact lines before adding them. Your own hooks and everything else in the file stay as they are.

| Agent | File |
|---|---|
| [Claude Code](https://code.claude.com/docs/en/hooks) | `settings.json`, in `~/.claude` or in the folder `CLAUDE_CONFIG_DIR` names |
| [Codex](https://developers.openai.com/codex/hooks) | `hooks.json`, in `~/.codex` or in the folder `CODEX_HOME` names |
| [Antigravity](https://antigravity.google/docs/hooks) | `hooks.json`, in `~/.gemini/config`. One block called `stardust` |
| [OpenCode](https://opencode.ai/docs/plugins/) | `plugins/stardust.js`, in `~/.config/opencode` or in the folder `OPENCODE_CONFIG_DIR` names. A file of its own |

Turning it off removes only those lines, and Stardust forgets what it had seen of that agent. If the file cannot be understood, Stardust says so and does not touch it. The same if the `stardust` block of Antigravity has something that Stardust did not write, or if the file of OpenCode is not exactly as Stardust wrote it.

Each hook runs `stardust hook`, which tells the Stardust service what happened and ends. It never writes anything or fails, even when Stardust is closed, and gives up by itself if something is slow. Those that report a start, a tool or a subagent run in the background. The agent waits for the rest, because it would cut them when it exits.

### Codex asks you to approve them

Codex does not run new or changed hooks until you approve them. The next time you open `codex` in a terminal it asks you to review them, and you can also type `/hooks`. `codex exec` skips them without saying so.

Stardust never approves them for you nor changes `config.toml`. It only reads there whether they are approved, and Settings says so while nothing can arrive because of it. If Stardust moves to another folder, you have to add the hooks again and approve them again.

### Antigravity asks before using a tool as always

An empty answer of a hook changes nothing in Antigravity: `stardust hook` neither approves nor blocks a tool. On Linux and macOS Antigravity only waits for the hook that reports the end of a turn. On Windows it waits for all of them, less than a second each at most.

### OpenCode uses a plugin

OpenCode has no hooks that run a command, so Stardust adds a small plugin that listens to its events and passes them to `stardust hook`. It changes nothing in OpenCode: it does not touch prompts, tools or permissions. OpenCode does not wait for it while it works. On exit it waits for the last notices to be delivered, 0.3 seconds at most.

It needs OpenCode 2. The plugins of OpenCode 1 are different.

OpenCode has a background service. Once you open `opencode` in a terminal, the service stays on and does the work of all the sessions, also of `opencode run`. The plugin runs in that service, which does not say who asked for each session. Stardust finds it out on your computer by looking at the `opencode` processes that are open:

- An `opencode run` whose message is the one the session got.
- If there is none, an `opencode run` without a message, which reads it from its input, in the same folder.
- For what you type, the `opencode` open in a terminal in the same folder.

The messages in those command lines are only compared. They are neither sent nor kept. If two programs ask for exactly the same thing in the same folder at once, the run appears without the name of a program. `opencode run --standalone` does not use the service, so there is nothing to find out.

## What it shows

- **One entry for each launch of a program**, with its name. All the agents it starts are together, each with its icon. A session you start yourself in a terminal appears as *Terminal*.
- **The order comes from the times.** Runs that overlap share a column. Stardust does not know which run needs which, or what the program will start later.
- For each run: agent, folder, branch, model, state, time, tools used, subagents and, when known, the name given with `--agent`.

| State | Meaning |
|---|---|
| Running | It is working |
| Waiting for you | A session in a terminal finished its turn or asks for permission. Answer there |
| Finished | It ended after answering |
| Failed | Its last turn ended with an error, such as a usage limit |
| Cut off | It ended without answering, or its process disappeared |

Finished launches are kept for seven days, with a limit on how many.

## Privacy

Nothing leaves the computer. Prompts, answers and what goes in and out of the tools are dropped by `stardust hook` before sending anything. If you choose **Visible** in Settings, Stardust keeps the start of the last prompt and the last answer of each run. Going back to **Hidden** deletes them.

The name of the program comes from the processes above the agent. Only the name of the program or script is used. The rest of the command line is neither shown nor kept.

When a request of Codex fails, only the kind of failure is kept, not its message. The same with Antigravity and OpenCode.

## What it cannot see

- Runs that started before turning it on.
- Runs in containers, on other computers, or in WSL when Stardust is on Windows.
- Runs with another configuration folder, or with hooks disabled: `disableAllHooks`, `--bare` or `hooks = false`, or an organization that only allows its own hooks.
- What happened while the Stardust service was closed. A run still going appears with its next event.
- On Windows, the name of a script run by a shell or an interpreter. The name of the program appears instead.

With Claude Code:

- The moment you approve a permission or interrupt a turn: Claude Code does not tell it to these hooks. The state is corrected with the next event.

With Codex:

- Runs with `--ignore-user-config`.
- A session appears with its first message, not when you open it.
- After you approve a permission, it stays as waiting for you until Codex goes on with the model.
- The sessions in a terminal share a background service of Codex. When you close the terminal the session stays there and Codex says it has ended after half an hour, so until then it appears as waiting for you. With `codex --no-daemon` it ends at once.
- Web searches and other tools that run on the servers of OpenAI.
- In its text mode, `codex exec` writes a couple of lines in its error output for each hook it waits for. Its answer and `--json` do not change.

With Antigravity:

- The answers, even with **Visible**: Antigravity does not give them to its hooks, and Stardust does not read its conversations.
- That it asks for permission to use a tool, or that you interrupt a turn: there is no hook for either. It appears as running until its next event. A question it asks you with `ask_question` does appear as waiting for you.
- In `agy -p`, that a tool was denied for lack of permission. Antigravity ends there without telling the hooks, so the run appears as cut off.
- The moment a run ends. Stardust looks every few seconds at whether its process is still there, so it may appear as running for some ten seconds more.
- A subagent that is stopped, until the turn ends.
- A session in a terminal, until its first message.
- Sessions attached to its shared server: `agy server`, `--server`, the agent view or the `sharedServer` setting. Their hooks run in the server and nothing says when they end, so they are left out. `agy -p` never uses it.
- The Antigravity app and its IDE. They read the same hooks, but only `agy` is shown.
- On Windows, that a run was started with `-p`. After answering it appears as waiting for you until it ends.

With OpenCode:

- Sessions that no `opencode` in this computer asked for: the desktop app, the web, an editor through `opencode acp` or another computer.
- A session in a terminal, until its first message, and the ones you move to a folder other than the one where you opened `opencode`.
- If you have several `opencode` open in the same folder, which of them has each session. All count as the last one you opened, so they may appear as finished before time. They come back with your next message.
- A run that uses the service and is stopped by force. OpenCode goes on with it in the service, and it appears as running until it really ends.
- With `--standalone`, or when the service is off, the moment a run is stopped by force. Stardust looks every few seconds at whether its process is still there, so it may appear as running for some ten seconds more.
- Who asked for the work that OpenCode resumes. When a private run is stopped by force, OpenCode goes on with it the next time it starts, and that run changes from cut to finished.
- That it is waiting to try again after an error, such as a usage limit. It appears as running.
- What a denied permission stopped in `opencode run`.
- Runs with the plugin turned off in `plugins`, for example with `"-*"`.
- On Windows, which `opencode run` asked for each session when it uses the service, unless all the `opencode` open come from the same program.
