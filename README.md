<div align="center">

<img src="docs/logo/header.svg" alt="Stardust" width="100%">

<br>

**Runs several AI workflows at once, each in its own Git worktree and inside a sandbox.**

[Before you use it](#before-you-use-it) · [Build it](#build-it) · [First use](#first-use) · [Documentation](#documentation) · [Security](docs/security.md)

</div>

Stardust is a desktop app for working with several AI coding agents at once. It does not include an agent: it runs the ones you already have, Claude Code, Codex, OpenCode or Antigravity (`agy`).

Running agents in parallel by hand means many terminals, changes that get mixed up and approving every command or none. Stardust puts all of them in one window, can give each its own copy of the repository, runs them inside a sandbox and shows you the changes before they are merged.

**State: prototype.** It only runs agents on Linux. There are no published versions yet: you build it from the source. It has been tested on a single system, described in [Requirements](#requirements). There are scripts to build it for macOS and Windows, but it cannot run agents there and has not been tested on a real machine.

![A workflow in Stardust: its steps drawn as a graph, with three of them side by side, and the one that waits for approval](docs/images/workflow.png)

![A session in Stardust: the conversation with the agent on the left and the changes it made on the right](docs/images/session.png)

<sub>Both screenshots use sample data. The workflow of the first one has steps of its own, not the usual ones.</sub>

## What it does

- **Sessions.** A conversation with an agent about a repository. You see what it reads, edits and runs, and its changes next to the conversation.
- **Workflows.** A task goes through several steps: an agent plans it, an agent writes it, your own check command runs, an agent reviews it and you approve the result. You can also define your own steps, some of them at once.
- **Separate copies.** Every workflow works in its own Git worktree. A session does if you choose it.
- **Delivery.** On approval, the work is merged locally or a draft pull request is opened.
- **Editor, search and terminal** for what you want to look at or retouch yourself.
- **Work from other programs.** Scripts can show their progress here, and you can see the agents that other programs start.

## Before you use it

- **Agents do not ask for permission.** Stardust starts all of them with the options that skip or approve their permission questions. What limits them is the sandbox, not a question.
- **A session works in your real folder and on your current branch by default.** The agent can change or delete files you have not committed. To keep it apart, choose "In a new worktree" in the branch picker when you start the session.
- **The sandbox** hides the rest of your home folder, your local network and the services of your computer. It does not protect from a flaw in the kernel.
- **Agents have access to the Internet.** They can send out what they can read: the repository with its history, and files that Git ignores, such as a `.env`, if they work in your folder.
- **Agents use your account with the provider**, and its quota or money. They can reach the session or the API key you give Stardust, which is separate from the one you use every day.

Read [the threat model and the accepted risks](docs/security.md) before using it with a repository that matters.

## Requirements

To run agents on Linux:

| What | Minimum | Why |
|---|---|---|
| [bubblewrap](https://github.com/containers/bubblewrap) | 0.11.0, not installed as setuid | The sandbox uses its overlay options |
| [passt](https://passt.top) (`pasta`) | 2025_04_15 | Earlier ones lack `--map-guest-addr` or reject the value `none` |
| systemd | A user session, with cgroups v2 | Limits of memory and processes |
| `git`, `iproute2`, `util-linux` | | Repositories, network and processes of the sandbox |
| `gh`, signed in | | Only for issues and pull requests |
| An agent | | `claude`, `codex`, `opencode` or `agy`, installed by you |

Check the first two with `bwrap --version` and `pasta --version`. Debian writes the version of `passt` as `0.0~git20250415`. The packages of Debian 12 and Ubuntu 24.04 are older than both minimums, so agents do not start there with them. Those of Debian 13 and Ubuntu 26.04 are recent enough, but only the first has been tried, through a derivative.

**Tested on:** one x86_64 computer with a distribution based on Debian 13, bubblewrap 0.12.0 and passt 2025_05_03. Other systems have not been tested.

Some systems restrict the user namespaces that the sandbox needs. Ubuntu can do it through AppArmor, and then agents may fail to start. This has not been tested. The restriction can be lifted with `kernel.apparmor_restrict_unprivileged_userns=0`, but that lowers the security of the whole computer, not only for Stardust.

## Build it

You need a C compiler, `curl`, `xz` and the development files of four libraries. On Debian and its derivatives:

Agents work in a sandbox. You can also let them ask you before acting, decide on their own or have full access, for one session, a project or everything: [`docs/permission-modes.md`](./docs/permission-modes.md).

```sh
sudo apt install build-essential curl xz-utils \
    libxkbcommon-x11-dev libwayland-dev libxcb1-dev libfontconfig-dev \
    bubblewrap passt iproute2 util-linux git
```

Then, from the folder of the repository:

```sh
scripts/setup-toolchain.sh        # Rust 1.100.1 in .toolchain/, without touching yours
scripts/cargo build --release -p stardustd -p stardust-app
target/release/stardust-app
```

`setup-toolchain.sh` only works on x86_64 Linux. Elsewhere, install Rust 1.100.1 yourself: `scripts/cargo` uses the `cargo` in your `PATH` if there is no `.toolchain/`.

You can also [build a `.deb` and install it](docs/packaging.md).

## First use

1. Open `target/release/stardust-app`. It starts the background service, `stardustd`, if it is not running.
2. In **Settings > Agent accounts**, sign in to an agent. It is a session only for Stardust. To use an API key instead, run `target/release/stardust login claude --api-key` (or `codex`, or `agy`). OpenCode has no sign-in here: Stardust uses the API keys saved in OpenCode.
3. Choose **New project** and give it a folder with a Git repository, or clone one from GitHub.
4. Press `Ctrl+N`, choose the project and the agent, choose "In a new worktree" in the branch picker and write what you want.
5. Look at the changes with `Ctrl+D`. Merge them or open a draft pull request from the session.

A workflow starts from the terminal, with the app or the service running:

```sh
target/release/stardust run --repo ~/projects/my-repo --base main \
    --name "Export to CSV" --task "Add a button that exports the invoices to CSV" \
    --check "npm test"
```

It shows up in the app, which tells you when it needs an answer or your approval.

`Ctrl+K` opens the palette, with every action and its shortcut.

## Documentation

| Document | What it explains |
|---|---|
| [Using Stardust](docs/guide.md) | Projects, sessions, files, the terminal, text size and shortcuts |
| [Workflows](docs/workflows.md) | Their steps, how to start them and how to decide from the terminal |
| [Security](docs/security.md) | What is protected, how, and the accepted risks |
| [Reviewing with Stardome](docs/stardome.md) | The optional security review |
| [Another editor](docs/editors.md) | Opening files and folders in the editor you use |
| [Agents in other programs](docs/agent-runs.md) | Seeing the runs that start outside Stardust |
| [External programs](docs/external.md) | The protocol to show the work of your own scripts |
| [Packages and updates](docs/packaging.md) | Installers, updating and where the data is |
| [Decisions](docs/adr) | Why it is built this way |

## Development

`scripts/check` runs everything a change must pass: format, clippy and all the tests. The tests use the real sandbox, so they need the [requirements](#requirements) above, but no agent or account.

| Folder | What it is |
|---|---|
| `app/` | The window (GPUI) and its design tokens |
| `daemon/` | `stardustd`, which keeps the state and directs the work, and the `stardust` terminal command |
| `runtime/` | Git, sandbox, GitHub and the agent tools |
| `review/` | Running Stardome and reading its answer |
| `core/` | Domain and protocol, without I/O |
| `system/` | What is specific to each system: Linux, macOS and Windows |
| `texts/` | The visible texts, in English and Spanish |
| `packaging/` | The packages and installers of each system |
| `docs/prototype/` | The first mockup of the design, in HTML. It is not the app |

## License

Stardust is under the [MIT license](LICENSE).

The icons of the agents and of the file types come from other projects and keep their own licenses and trademarks: see [`app/icons/LOGOS.md`](app/icons/LOGOS.md) and [`app/icons/files/LICENSE`](app/icons/files/LICENSE). The Rust dependencies, listed in `Cargo.lock`, also have their own.

Stardust is an independent project. It is not an official product of Anthropic, OpenAI, Google, OpenCode or GitHub, and they do not endorse it. Their names and logos only identify the tools it works with.
