# Development

`scripts/check` runs everything a change must pass: format, clippy and all the tests. The tests use the real sandbox, so they need the [requirements](building.md#requirements) of the sandbox, but no agent or account.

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

Several worktrees can run `scripts/check` at once: they take turns to build, but not to test.
