<div align="center">

<img src="docs/logo/header.svg" alt="Stardust" width="100%">

<br>

<br>

**Put several coding agents to work at once. You decide what gets in.**

[What you can do](#what-you-can-do) · [Try it](#try-it) · [Good to know](#good-to-know-before-you-start) · [Documentation](#documentation) · [Security](docs/security.md)

</div>

You ask a coding agent for something and then you wait. If you open a second one, they step on each other's changes. With a third, you no longer know which one has finished and which one is waiting for you.

Stardust is a desktop app that puts them all in one window. Each one can work on its own copy of your project, and nothing reaches your code from those copies until you have seen it and said yes. It works with the agents you already use: Claude Code, Codex, OpenCode and Antigravity.

It is for Linux, macOS and Windows. It is still a prototype, and for now there are only [test versions](https://github.com/termi7805/stardust/releases).

<img src="docs/images/overview.png" alt="The Stardust window: on the left, the projects with several agents at work; in the middle, the conversation with one of them; on the right, the code it changed" width="100%">

<br>

## What you can do

### Ask for several things at once

Give the search box to one agent, the footer to another and the slow start to a third. Each can have its own copy of the project, so they do not get in each other's way, and you choose which agent does what.

<img src="docs/images/several.png" alt="Five tasks running at once, four of them with a different agent each: OpenCode, Claude Code, Antigravity and Codex" width="100%">

<br>

### See what changed before you say yes

You get the agent's explanation and, next to it, every line it added or removed. If something is not right, comment on the line and the agent fixes it. If it is, one button brings it in.

<img src="docs/images/changes.png" alt="The changes of one agent, with the added lines in green and the removed one in red, and the buttons to open a pull request or merge them" width="100%">

<br>

### Hand over a whole task and keep the last word

For something bigger, split the task into steps. Agents plan it and write it, some of them at the same time, your own tests run, and at the end it stops and waits for you.

<img src="docs/images/steps.png" alt="A task drawn as a graph: a plan, three parts written at the same time, the tests, and a last step that waits for your approval" width="100%">

<br>

### Choose how much freedom they get

By default, on Linux and macOS, each agent works locked in a sandbox, inside your project, and does not interrupt you. On Windows there is no sandbox yet: each agent asks you before acting. If you prefer, on any system it can ask you first, check its own actions or have full access. You choose for everything, for a project or for a single conversation. [The four modes](docs/permission-modes.md).

### Know who needs you

Questions, approvals and problems come together in one place. You can do something else in the meantime: Stardust tells you when it is your turn.

<img src="docs/images/pending.png" alt="The list of what needs you: a question to answer, a task ready to review and one that failed" width="100%">

<br>

### And also

- **Look and retouch.** Open any file, search in all of them and edit without leaving the window.
- **A terminal of your own** in the folder of each task.
- **Start the project** of each task from its window, several at once if you want to compare.
- **Pull requests.** Send the result to GitHub as a draft.
- **Your other agents too.** If you turn it on, you also see the ones that your scripts or your terminal start.

## Better with Stardome

[Stardome](https://github.com/termi7805/stardome) looks for security problems in the changes, on your computer and without AI. It is a separate program and it is optional.

With it, Stardust can review what each agent did when it finishes and show what it finds next to the line. You can ask the agent to fix it from there, and Stardome checks again. [How they work together](docs/stardome.md).

<img src="docs/images/stardome.png" alt="A session with its changes open and a serious finding of Stardome under the line that stops checking a certificate" width="100%">

<br>

## Try it

You need Git and at least one of the agents installed. On Debian 13 or a system based on it, with an Intel or AMD processor (x86_64):

Agents work in a sandbox, except [on Windows](docs/permission-modes.md#on-windows). You can also let them ask you before acting, decide on their own or have full access, for one session, a project or everything: [`docs/permission-modes.md`](./docs/permission-modes.md).

On macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/termi7805/stardust/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/termi7805/stardust/main/install.ps1 | iex
```

It downloads the file of your computer from the [releases](https://github.com/termi7805/stardust/releases), checks its SHA-256 and installs it. The same line updates it. On Linux it needs Debian 13, Ubuntu 26.04 or later, or one based on them.

To build it instead, on Linux:

```sh
sudo apt install build-essential curl xz-utils git bubblewrap passt iproute2 util-linux \
    libxkbcommon-x11-dev libwayland-dev libxcb1-dev libfontconfig-dev

git clone https://github.com/termi7805/stardust
cd stardust
scripts/setup-toolchain.sh
scripts/cargo build --release -p stardustd -p stardust-app
target/release/stardust-app
```

Then, in the window:

1. Sign in to your agent in **Settings > Agent accounts**.
2. Create a project from a folder on your computer or from GitHub.
3. Press `Ctrl+N`, choose "In a new worktree" in the branch picker, which gives the agent its own copy, and write what you want.

macOS, Windows, another Linux, or something does not start? [Requirements and building](docs/building.md). Tasks with steps start from the terminal: [Workflows](docs/workflows.md).

## Good to know before you start

- **By default, on Linux and macOS, agents do not ask for permission.** They read, write and run commands on their own, locked in a sandbox without access to the rest of your personal files or to your local network. The [other modes](docs/permission-modes.md) work without that sandbox.
- **On Windows there is no sandbox yet** ([#253](https://github.com/termi7805/stardust/issues/253)). Agents work as your user, and by default they ask for your permission before they act.
- **By default, an agent works in your real folder.** There it can change or delete what you have not saved in Git. Choose "In a new worktree" to give it a copy.
- **They have access to the Internet.** They could send out what they can read: your project, its history and, in your real folder, files with secrets such as `.env`.
- **They use your account** with Claude, OpenAI, Google or whoever you choose, and spend its quota or its money. You sign in only for Stardust, and the agents can reach that session.

The sandbox lowers the risk, but it is not perfect. Before using it with a project that matters, read [what is protected and what is not](docs/security.md).

## Documentation

| Document | What it explains |
|---|---|
| [Using Stardust](docs/guide.md) | Projects, sessions, files, the terminal, text size and shortcuts |
| [Workflows](docs/workflows.md) | Tasks with steps: how to start them and how to decide from the terminal |
| [Permission modes](docs/permission-modes.md) | What an agent may do, and how to answer its requests |
| [Security](docs/security.md) | What is protected, how, and the accepted risks |
| [Reviewing with Stardome](docs/stardome.md) | The optional security review |
| [Another editor](docs/editors.md) | Opening files and folders in the editor you use |
| [Agents in other programs](docs/agent-runs.md) | Seeing the runs that start outside Stardust |
| [External programs](docs/external.md) | The protocol to show the work of your own scripts |
| [Requirements and building](docs/building.md) | Minimum versions, what has been tested and how to build it |
| [Packages and updates](docs/packaging.md) | Installers, updating and where the data is |
| [Development](docs/development.md) | The folders of the code and the checks of a change |
| [Decisions](docs/adr) | Why it is built this way |

## License

Stardust is under the [MIT license](LICENSE).

The icons of the agents and of the file types come from other projects and keep their own licenses and trademarks: see [`app/icons/LOGOS.md`](app/icons/LOGOS.md) and [`app/icons/files/LICENSE`](app/icons/files/LICENSE). The Rust dependencies, listed in `Cargo.lock`, also have their own.

Stardust is an independent project. It is not an official product of Anthropic, OpenAI, Google, OpenCode or GitHub, and they do not endorse it. Their names and logos only identify the tools it works with.
