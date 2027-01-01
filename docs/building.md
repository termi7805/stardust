# Requirements and building

Stardust is a prototype. There are only test versions: [install one](packaging.md#installing) or build it from the source. It runs agents on Linux, macOS and Windows (there, [without a sandbox](permission-modes.md#on-windows)), but only Linux has been tested on a real machine.

## Requirements

To run agents on Linux:

| What | Minimum | Why |
|---|---|---|
| [bubblewrap](https://github.com/containers/bubblewrap) | 0.11.0, not installed as setuid | The sandbox uses its overlay options |
| [passt](https://passt.top) (`pasta`) | 2025_04_15 | Earlier ones lack `--map-guest-addr` or reject the value `none` |
| systemd | 254, with a user session and cgroups v2 | Limits of memory and processes |
| `git`, `iproute2`, `util-linux` | | Repositories, network and processes of the sandbox |
| `gh`, signed in | | Only for issues and pull requests |
| An agent | | `claude`, `codex`, `opencode` or `agy`, installed by you |

Check the first two with `bwrap --version` and `pasta --version`. Debian writes the version of `passt` as `0.0~git20250415`. The packages of Debian 12 and Ubuntu 24.04 are older than both minimums, so agents do not start there with them. Those of Debian 13 and Ubuntu 26.04 are recent enough, but only the first has been tried, through a derivative.

**Tested on:** one x86_64 computer with a distribution based on Debian 13, bubblewrap 0.12.0 and passt 2025_05_03. Other systems have not been tested.

Some systems restrict the user namespaces that the sandbox needs. Ubuntu can do it through AppArmor, and then agents may fail to start. This has not been tested. The restriction can be lifted with `kernel.apparmor_restrict_unprivileged_userns=0`, but that lowers the security of the whole computer, not only for Stardust.

On macOS the sandbox is part of the system, and on Windows [there is none yet](permission-modes.md#on-windows). On both you need `git`, an agent and, for issues and pull requests, `gh`. Windows does not need WSL. To check the sandbox on a Mac, without agents or accounts, run `stardustd sandbox-check`.

## Build it

You need a C compiler, `curl`, `xz` and the development files of four libraries. On Debian and its derivatives:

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

You can also [build a `.deb` and install it](packaging.md).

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
