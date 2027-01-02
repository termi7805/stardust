# Using Stardust

Shortcuts are written for Linux. On macOS, `Cmd` takes the place of `Ctrl`.

The examples use the `stardust` command. The `.deb` package installs it; on macOS, or if you built Stardust from the source, Settings offers to add it to your `PATH`.

On macOS, an app opened from Finder does not get the `PATH` of your terminal. Stardust looks for `git`, `gh`, Node, npm and the rest in the usual folders (Homebrew, MacPorts, nvm, fnm, Volta, asdf, mise, pnpm, Bun, Deno, Cargo, Go and `~/.local/bin`), and uses the Node version you chose as the default of nvm or fnm. It does not run your shell for this. A program kept elsewhere has to be called by its whole path in the commands of a project, or Stardust opened from the terminal.

## Projects

A new project comes from a folder on your computer or from GitHub. Cloning uses the authentication `git` already has (SSH, its credential manager or `gh auth login`); Stardust never asks for a token. Git LFS files are left as pointers until you run `git lfs pull`. From a terminal:

```sh
stardust clone owner/repo
```

Each project can have three optional commands, in its preferences:

| Command | What it does |
|---|---|
| Setup | Prepares every new worktree before its agent starts |
| Check | A workflow must pass it before it can be delivered |
| Start | Starts the project in a session, when you ask |

They run [in the same sandbox as the agents](security.md#preparing-and-starting-a-project). On Windows there is no sandbox yet, so they run as your user.

## Sessions

`Ctrl+N` starts one. By default it works in your folder and on your branch. Choose "In a new worktree" in the branch picker for a separate copy that starts from the branch you pick. [What changes between the two](security.md#where-a-session-works).

`Ctrl+D` shows or hides the changes. Work in a worktree of its own can be merged into the branch it started from, or opened as a draft pull request.

## Agent accounts

Each agent needs its own session for Stardust, apart from the one you use every day. Start it from Settings, from the agents menu or with `stardust login claude|codex|agy`, which accepts `--api-key`. `stardust logout` closes it and `stardust backends` says which agents are ready. OpenCode is only used with the API keys saved in it.

On macOS, if you have not signed in to Claude Code in Stardust, it uses the session that Claude Code already has on the computer, [without the sandbox](permission-modes.md#on-macos-with-the-claude-code-session-of-the-computer). Settings says which one is in use. To use one of its own, sign in there; to go back, sign out. Signing out of Stardust never closes the session of the computer.

A session of Claude Code started on macOS with an earlier version of Stardust stayed in the Keychain and is not used: sign in again.

## Starting the project

`Ctrl+R` opens the panel with Start, Stop and the output. It is also in the menu of the session and in the palette.

Each session gets a free port of its own in the `PORT` variable, so that several can run at once. Use it in the command if the tool does not read it by itself, for example `vite --port $PORT`, or `vite --port $env:PORT` on Windows. The project can be opened from this computer at `http://localhost:<port>`.

## Files

`Ctrl+E` shows the files of the session or project you are in. From anywhere else, such as Home, it first lists the projects, with their sessions, branch and uncommitted changes. Type to find one and choose it; the arrow above its files goes back to the list. Finding a file, finding or replacing text and opening the files in another window ask in the same way, and go on in the project you choose.

`Ctrl+Shift+O` opens the file at its line, the folder or the worktree in the editor you use: [Another editor](editors.md).

## Terminal

`Ctrl+Shift+J`, or Terminal next to Events in the status bar, opens a terminal in the folder of the session or of the project.

It is yours, not the agent's: your shell, with your permissions and [outside the sandbox](security.md#the-persons-terminal). While it has the keyboard, `Ctrl+C`, `Ctrl+R` and the rest go to the shell, and these are its own:

| Shortcut | What it does |
|---|---|
| `Ctrl+Shift+C`, `Ctrl+Shift+V` | Copy and paste |
| `Ctrl+Shift+T`, `Ctrl+Shift+W` | Open another terminal, close this one |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next and previous terminal |
| `Ctrl+Shift+J` | Leave it |

Hiding the panel or changing session stops nothing. Closing a terminal or Stardust ends what runs in it, and asks first.

## Monitor

Monitor, at the right of the status bar, shows the processor and the memory in use, and what your agents use of them. Agents counts everything that Stardust has started, such as the agents and the commands of a project, with what they start in turn and in any mode. It does not count the agents that you open outside Stardust. Nothing is measured while it is closed.

## Text size

`Ctrl` with `+`, `-` and `0` make all the text larger, smaller or its usual size, in every window. In Settings, the interface and the code each have their own size, as a percentage or in pixels.

## Shortcuts

| Shortcut | What it opens |
|---|---|
| `Ctrl+K` | The palette, with every action and its shortcut |
| `Ctrl+H` | Home (Linux and Windows only) |
| `Ctrl+N` | A new session |
| `Ctrl+T` | Pending: what needs a decision from you |
| `Ctrl+G` | The graph of the workflow |
| `Ctrl+D` | The changes |
| `Ctrl+E` | The files |
| `Ctrl+P`, `Ctrl+Shift+F` | Find a file, find text in all of them |
| `Ctrl+J` | Events |
| `Ctrl+R` | The project: Start, Stop and its output |
| `Ctrl+,` | Settings |

## From other programs

Other programs can show their work here and receive your decisions with `stardust report`, even from a shell script: [External programs](external.md). Stardust can also show the Claude Code, Codex, Antigravity and OpenCode runs that other programs start, such as `claude -p` or `codex exec`, if you turn it on in Settings: [Agents in other programs](agent-runs.md).
