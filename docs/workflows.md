# Workflows

A workflow takes a task from the plan to a change ready to deliver. The app and the terminal also call it a job. It has its own Git worktree and runs in the background: closing the window does not stop it.

## Steps

Context → Preflight → Implement → Gate → Review → Fixes → Final gate → Approval

| Step | What happens |
|---|---|
| Context | An agent reads the task and the code, and writes a plan. It can ask you questions |
| Preflight | Your setup command. Without one, this step does not exist |
| Implement | An agent makes the changes |
| Gate | Your check command. If it fails, an agent tries to fix it, up to three times |
| Review | An agent looks for problems in the changes |
| Fixes | An agent fixes the critical ones |
| Final gate | Your check command again |
| Approval | You see the changes and decide |

Context and Review can only read. If the review finds nothing critical, Fixes and Final gate are skipped, because nothing has changed since the previous gate; you can still repeat them.

On approval, the work is merged locally or a draft pull request is opened. A green gate is a help, not a guarantee: [why](security.md#risks-accepted-in-the-prototype).

[Stardome](stardome.md) can add a security phase before the approval.

## Starting one

From a terminal, with the [`stardust` command](guide.md) in your `PATH` and the app or `stardustd` running:

```sh
stardust run --repo ~/projects/my-repo --base main \
    --name "Export to CSV" --task "Add a button that exports the invoices to CSV" \
    --check "npm test"
```

| Option | What it is |
|---|---|
| `--issue N` | Takes the task from a GitHub issue, in place of `--task`. Then `--name` is optional |
| `--check CMD` | The check command. Needed unless the project has one |
| `--setup CMD` | The setup command. By default, the one of the project |
| `--engine`, `--model`, `--effort` | The agent for every step: `claude`, `codex`, `opencode` or `agy`. Without them, the default agent of the project or, if it has none, Claude Code |
| `--pr` | Approving opens a draft pull request, in place of merging |

`stardust new spec.json` creates one with other steps.

## Following it

The app shows what needs you in Pending (`Ctrl+T`) and the steps in the graph (`Ctrl+G`). From a terminal:

```sh
stardust list                        # what needs you, and every workflow
stardust log J-1 implement           # what a step did
stardust diff J-1 approval           # its changes
stardust answer J-1 context "Yes"    # answers its questions
stardust approve J-1 approval        # reviews and approves
stardust reject J-1 approval "Why"
stardust retry J-1 implement
stardust cancel J-1                  # stops it; you can retry it later
```

`stardust help` lists the rest.
