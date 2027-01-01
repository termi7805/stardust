# ADR 0001: Rust, GPUI and a separate daemon

- **Status:** proposed (accepted once merged into `main`)
- **Date:** 2026-12-24

## Context

Stardust is a desktop ADE that orchestrates several agent workflows in isolated git worktrees. Agents, builds and tests compete for the RAM and CPU of the same machine, so the priority is that **Stardust uses as little as possible and leaves the rest to the worktrees**. The reference machine has 7.6 GB of RAM and integrated graphics.

It must be a native program, without a browser or a webview. The prototype in `docs/prototype/` defines the look and the UX, not the technology.

## Decision

1. **Rust** for the whole product.
2. **GPUI** for the interface, with a pinned version. It needs Rust ≥ 1.100, which will be pinned in `rust-toolchain.toml`.
3. **Two processes and a shared core:**

| Crate | Responsibility | Must not |
| --- | --- | --- |
| `stardust-core` | Domain, state machine and scheduling rules | Do I/O or depend on GPUI |
| `stardustd` | Agents, worktrees, resource limits and persistence | Depend on the UI |
| `stardust-app` | GPUI window: shows the state and sends orders | Own the state of the workflows |

4. **Unix socket** between app and daemon, with a versioned protocol that only the user can reach. Closing the window frees its memory and the workflows go on.
5. **SQLite** for state and events. The long output of the agents goes to files and the app loads only what is visible.
6. **Linux first.** The limits per worktree will use cgroups v2, and the isolation `bubblewrap`.
7. **Scheduling by free resources**, not only by a fixed number of slots.

## Resource budget

| Component | Target | State |
| --- | --- | --- |
| `stardustd` idle | < 30 MB and ~0 % CPU | To be validated |
| `stardust-app` idle | < 150 MiB, GPU included, and < 1 % of a core | The spike meets it; the real app is missing |
| `stardust-app` in use | 60 fps, or 30 in power-saving mode | The spike meets it; the real app is missing |

## Evidence

The GPUI spike (commit `851c56c`, on a branch that no longer exists) moved a DAG of 6 nodes and a log of 100,000 lines on an Intel HD 630:

- 60 fps while dragging and scrolling; 24–28 % and 43–45 % of a core, respectively.
- 0.7–0.8 % of a core when idle.
- 97 MiB of PSS plus 44 MiB reserved on the GPU, which may partly overlap.

The interaction was simulated. Live logs from several agents, Wayland and long sessions were not measured. It has not been built with Rust 1.100 yet either: 1.99.1 was used with a temporary change.

## Rejected alternatives

- **TypeScript with a web UI:** faster to develop, but it uses more resources and is not a native program.
- **Electron or Tauri:** they depend on Chromium or on a webview.
- **egui:** fast for prototypes, but a polished finish and text editor take more work.
- **iced:** it is plan B if GPUI fails; more of the pieces of an IDE would have to be built. It has not been measured.
- **A single process:** simpler, but closing the window would stop the workflows or keep its memory in use.

## Consequences

- The daemon can be developed and tested without an interface, and a failure of the app does not stop the workflows.
- A protocol has to be maintained, and starting, reconnecting and differing versions of app and daemon have to be handled.
- GPUI is pre-1.0: updating will bring breaking changes. Its use is limited to `stardust-app`.
- Building from scratch takes about 10 minutes on the reference machine.
- GPUI is Apache-2.0, but other Zed crates are GPL: the license has to be checked before reusing any of them.
- The HTML and CSS of the prototype are not reused. Its tokens are now in `app/tokens.json`, which is the source and generates Rust constants, so the criterion of issue #1 that asks for CSS variables has to change.

## When to review it

- The real app exceeds the budget and optimizing does not fix it.
- The live logs of 8 agents do not allow a smooth interaction.
- Updating GPUI costs more than migrating to iced.

## Outside this ADR

Domain model, protocol format, integration with the agents, terminal, code editor and support for macOS or Windows.
