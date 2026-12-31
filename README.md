<div align="center">

<img src="docs/logo/header.svg" alt="Stardust" width="100%">

<br>

**Runs several AI workflows at once, each in its own Git worktree and inside a sandbox.**

[Prototype](#working-prototype-linux) · [Install and update](#install-and-update) · [Security](docs/security.md) · [Decisions](docs/adr)

</div>

## Working prototype (Linux)

A native program in Rust: `stardustd` runs the jobs in the background, `stardust-app` is the window and `stardust` the terminal. Each job goes through these phases, in its own worktree and inside a sandbox:

Context → Preflight → Implement → Gate → Review → Fixes → Final gate → Approval

Context and Review can only read. If the review finds nothing critical, Fixes and Final gate are skipped, because nothing has changed since the previous gate; you can still repeat them.

The agents can be Claude Code, Codex, OpenCode or Antigravity (`agy`). On approval, the work is merged locally or a draft pull request is opened.

Agents work in a sandbox. You can also let them ask you before acting, decide on their own or have full access, for one session, a project or everything: [`docs/permission-modes.md`](./docs/permission-modes.md).

```sh
scripts/setup-toolchain.sh                      # Rust, inside the repository
scripts/cargo build --release -p stardustd -p stardust-app
target/release/stardust-app                     # starts the daemon if needed
target/release/stardust backends                # available agents
target/release/stardust clone owner/repo        # clones from GitHub and creates the project
```

Other programs can show their work here and receive your decisions with `stardust report`, even from a shell script: [`docs/external.md`](./docs/external.md). It can also show the Claude Code, Codex, Antigravity and OpenCode runs that other programs start, such as `claude -p`, `codex exec`, `agy -p` or `opencode run`, if you turn it on in the settings: [`docs/agent-runs.md`](./docs/agent-runs.md).

A new project comes from a folder on your computer or from GitHub. Cloning uses the authentication `git` already has (SSH, its credential manager or `gh auth login`); Stardust never asks for a token. Git LFS files are left as pointers until you run `git lfs pull`.

Each project can have three optional commands, in its preferences: one that prepares every new worktree before its agent starts, one that checks a job and one that starts the project. In a session, `Ctrl+R` (`Cmd+R` on macOS) opens the panel with Start, Stop and the output; it is also in the menu of the session and in the palette. Each session gets a free port of its own in the `PORT` variable, so that several can run at once: use it in the command if the tool does not read it by itself (`vite --port $PORT`). The project can be opened from this computer at `http://localhost:<port>`.

Files (`Ctrl+E`, `Cmd+E` on macOS) shows the files of the session or project you are in. From anywhere else, such as Home, it first lists the projects, with their sessions, branch and uncommitted changes: type to find one, choose it, and the arrow of its files goes back to the list. Finding a file, finding or replacing text and opening the files in another window ask in the same way, and go on in the project you choose.

Terminal, next to Events in the status bar, or `Ctrl+Shift+J` (`Cmd+Shift+J` on macOS) opens a terminal in the folder of the session, or of the project, in that same panel; `Ctrl+Shift+T` opens another one. It is yours, not the agent's: your shell, with your permissions and [outside the sandbox](./docs/security.md#the-persons-terminal). While it has the keyboard, `Ctrl+C`, `Ctrl+R` and the rest go to the shell: copy and paste with `Ctrl+Shift+C` and `Ctrl+Shift+V`, and leave with `Ctrl+Shift+J`. Hiding the panel or changing session stops nothing; closing a terminal or Stardust ends what runs in it, and asks first.

`Ctrl` with `+`, `-` and `0` (`Cmd` on macOS) make all the text larger, smaller or its usual size, in every window. In Settings, the interface and the code each have their own size, as a percentage or in pixels.

`Ctrl+Shift+O` (`Cmd+Shift+O` on macOS) opens the file at its line, the folder or the worktree of the session in the editor you use, chosen in Settings; it is also in their menus and the palette. How it works and which editors it knows: [`docs/editors.md`](./docs/editors.md).

Optionally, [Stardome](https://github.com/termi7805/stardome) reviews the security of the changes on your computer, without AI. Install it, turn it on in Settings > Stardome, and the changes of a session are reviewed when its agent finishes; also from the menu of the session or the palette. The session only shows a small sign if there are findings or the review could not finish, and it leads to them. Changes shows each finding next to its line, and F8 goes from one to the next. You can ask the agent to fix one from there, or all of them from the menu of the session or the palette: the request is written in the message box, and you send it. When the agent finishes, Changes says what is solved, what is left and what is new. What a workflow leaves for approval is reviewed too. Findings only warn, unless the rules that the project or the person has chosen make them block: then approving asks for confirmation. A workflow can also have a security phase: add it from the menu of the job or the palette and choose how many fixes it can ask for. Stardome reviews the changes before the approval, an agent fixes only what blocks and Stardome reviews again; if that is not enough, or the review fails, it stops and asks you. To have it from the start in new workflows, also those of `stardust run`, choose it in Settings > Stardome > New workflows, for all your projects or for each one. The rules can be the same for all your projects, and each project can set its own. [What is reviewed and what is not](./docs/security.md#reviewing-with-stardome).

It needs `git`, `bwrap`, `pasta` (package `passt`), `iproute2`, `util-linux` and a systemd user session; also `gh`, signed in, for issues and pull requests. Each tool needs its own session for Stardust: start it from Settings, from the agents menu or with `stardust login claude|codex|agy`, which accepts `--api-key`. Before using it with an important repository, read the [accepted risks](./docs/security.md#risks-accepted-in-the-prototype). Architecture decisions: [`docs/adr`](./docs/adr).

### Install and update

| System | Script, on that system | Result in `dist/` | State |
|---|---|---|---|
| Linux (Debian, Ubuntu and derivatives) | `packaging/linux.sh` | `stardust_<version>_<architecture>.deb` | Works |
| macOS | `packaging/macos.sh` | Unsigned `.dmg` | Not tested on a real machine; it cannot run agents yet |
| Windows | `packaging/windows.ps1` | Unsigned `.exe` installer | Not tested on a real machine; it cannot run agents yet |

The scripts use the Rust of the repository (`CARGO` chooses another one) and the date of the last commit, so that the same code gives the same Linux package. The macOS and Windows ones are not signed and their name says so: the system warns when they are opened.

```sh
sudo apt install ./dist/stardust_0.1.0_amd64.deb    # installs, and also updates
scripts/test-update old.deb new.deb                 # checks, without installing, that everything is kept
```

Updating or uninstalling does not touch the sessions, the settings or the accounts, which live outside the program: `~/.local/share/stardust` and `~/.local/state/stardust` on Linux, `~/Library/Application Support/stardust` on macOS and `%LOCALAPPDATA%\stardust` on Windows. On Linux and macOS, the previous service keeps running until it is restarted: from Settings or with `stardust shutdown`.

`scripts/check` runs everything a change must pass: format, clippy and all the tests. Several worktrees can run it at once: they take turns to build, but not to test.

`scripts/icons` rebuilds `app.png` and the icons of Linux, macOS and Windows from `app.svg`, `app-small.svg` and `app-mini.svg`, in `app/icons`.

| Folder | What it is |
|---|---|
| `app/` | The window (GPUI) and its design tokens |
| `daemon/` | `stardustd`, which keeps the state and directs the work, and the `stardust` terminal |
| `runtime/` | Git, sandbox, GitHub and the agent tools |
| `core/` | Domain and protocol, without I/O |
| `system/` | What is specific to each system: Linux, macOS and Windows |
| `packaging/` | The packages and installers of each system |
| `texts/` | The visible texts, with one catalog per language (`es.rs` and `en.rs`) |

## Visual Identity & Design Prototype

Project Stardust uses the **Void Starlight · Deep Cerenkov** aesthetic: restrained deep-void monochrome surfaces, specular top-edge catchlights, semantic-colored workflow nodes, and a surgical Cerenkov blue (`#69b4ff`) spark for active execution.

- **Interactive Prototype (`v0.1-alpha`):** [`docs/prototype/index.html`](./docs/prototype/index.html)
- **Design Tokens:** [`app/tokens.json`](./app/tokens.json)
- **Prototype Reference & Anchors:** [`docs/prototype/README.md`](./docs/prototype/README.md)

### Core Multi-Workflow Views
1. **Overview Matrix (`#view-matrix`)** — Live 2-column grid of all concurrent workflows with miniature interactive DAG topologies and one-click Approve/Retry actions.
2. **Focused Workflow DAG (`#view-canvas`)** — Draggable node graph with phase columns (*Plan*, *Parallel Execution*, *Verify & Gate*), semantic colored borders, and clickable Handoff Contracts.
3. **Split Dual-View (`#view-split`)** — Side-by-side operation of two simultaneous workflows with a shared contextual Inspector.
4. **Global Timeline (`#view-timeline`)** — Cross-workflow temporal execution view across all active branches and sandboxes.
