# Seeing the Claude Code runs of other programs

Stardust can show the `claude -p` runs and the Claude Code sessions that start outside it: a script that launches several at once, a scheduled task or a session in your terminal. It only looks. It cannot stop them or answer them.

It is off until you turn it on in **Settings → Claude Code in other programs**.

## What turning it on does

It adds [hooks](https://code.claude.com/docs/en/hooks) to Claude Code's `settings.json`, in `~/.claude` or in the folder `CLAUDE_CONFIG_DIR` names. Settings shows the exact lines before adding them. Your own hooks and everything else in the file stay as they are.

Turning it off removes only those lines, and Stardust forgets what it had seen. If the file cannot be understood, Stardust says so and does not touch it.

Each hook runs `stardust hook`, which tells the Stardust service what happened and ends. It never writes anything or fails, even when Stardust is closed, and gives up by itself if something is slow. Those that report a start, a tool or a subagent run in the background. Those that report an end are waited for by Claude Code, because it would cut them when it exits.

## What it shows

- **One entry for each launch of a program**, with its name. A session you start yourself in a terminal appears as *Terminal*.
- **The order comes from the times.** Runs that overlap share a column. Stardust does not know which run needs which, or what the program will start later.
- For each run: folder, branch, model, state, time, tools used, subagents and, when known, the name given with `--agent`.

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

The name of the program comes from the processes above Claude Code. Only the name of the program or script is used. The rest of the command line is neither shown nor kept.

## What it cannot see

- Runs that started before turning it on.
- Runs in containers, on other computers, or in WSL when Stardust is on Windows.
- Runs with another configuration folder, or with hooks disabled: `disableAllHooks`, `--bare`, or an organization that only allows its own hooks.
- What happened while the Stardust service was closed. A run still going appears with its next event.
- The moment you approve a permission or interrupt a turn: Claude Code does not tell it to these hooks. The state is corrected with the next event.
- On Windows, the name of a script run by a shell or an interpreter. The name of the program appears instead.
