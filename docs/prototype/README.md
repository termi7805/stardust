# Project Stardust — UI Prototype (v0.1-alpha)

Interactive HTML prototype defining the visual identity (**Void Starlight · Deep Cerenkov**) and multi-workflow UX architecture of **Project Stardust** (Agentic Development Environment).

## Files

- [`index.html`](./index.html) — Self-contained interactive prototype (open directly in any modern browser).
- [`stardust.tokens.json`](./stardust.tokens.json) — Canonical color, surface, border, typography, and layout design tokens.

## Aesthetic Direction: Void Starlight · Deep Cerenkov

- **Base surfaces:** Deep void (`#040508`) → chrome (`#080a10`) → panel (`#0c0f16`) → elevated (`#121722`) with specular top catchlights.
- **Primary CTA accent:** Pure starlight white (`#f4f7fc`).
- **Active execution spark:** Surgical Cerenkov blue (`#69b4ff`) reserved for active edges, running nodes, and telemetry highlights.
- **Semantic workflow node borders:** Emerald (`#38d9a9`) verified, Cerenkov blue (`#69b4ff`) running, amber-gold (`#f4c95d`) human sign-off gate, crimson (`#f87171`) fault/retry, slate (`#64748b`) queued.

## Stable Reference Anchors (for GitHub Issues)

Open `docs/prototype/index.html` with any of the following URL hashes to jump directly to the referenced view or inspect the corresponding zone:

| Reference Anchor | View / Component | Mapped Issue |
| --- | --- | --- |
| `docs/prototype/index.html#zone-titlebar` | App Titlebar, Command Palette (`⌘K`), Global Telemetry | `ST-01` |
| `docs/prototype/index.html#zone-sidebar` | Activity Bar, Concurrent Workflows Navigator & Explorer | `ST-02` |
| `docs/prototype/index.html#view-matrix` | Multi-Workflow Overview Matrix (all workflows live) | `ST-03` |
| `docs/prototype/index.html#view-canvas` | Focused Workflow DAG with Phase Columns & Drag-and-Drop | `ST-04` |
| `docs/prototype/index.html#view-split` | Split Dual-Workflow Side-by-Side View | `ST-05` |
| `docs/prototype/index.html#view-timeline` | Global Cross-Workflow Execution Timeline | `ST-06` |
| `docs/prototype/index.html#zone-inspector` | Node Inspector, Tool Waterfall, Handoff JSON & Directives | `ST-07` |
| `docs/prototype/index.html#zone-dock` | Multi-Workflow Event Bus, Sandbox Terminal & Gates Dock | `ST-08` |
