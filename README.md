# project-stardust

**Agentic Development Environment (ADE)** designed for orchestrating multiple concurrent AI workflows across isolated git worktrees.

## Visual Identity & Interactive Prototype

Project Stardust uses the **Void Starlight · Deep Cerenkov** aesthetic: restrained deep-void monochrome surfaces, specular top-edge catchlights, semantic-colored workflow nodes, and a surgical Cerenkov blue (`#69b4ff`) spark for active execution.

- **Interactive Prototype (`v0.1-alpha`):** [`docs/prototype/index.html`](./docs/prototype/index.html)
- **Design Tokens:** [`docs/prototype/stardust.tokens.json`](./docs/prototype/stardust.tokens.json)
- **Prototype Reference & Anchors:** [`docs/prototype/README.md`](./docs/prototype/README.md)

### Core Multi-Workflow Views
1. **Overview Matrix (`#view-matrix`)** — Live 2-column grid of all concurrent workflows with miniature interactive DAG topologies and one-click Approve/Retry actions.
2. **Focused Workflow DAG (`#view-canvas`)** — Draggable node graph with phase columns (*Plan*, *Parallel Execution*, *Verify & Gate*), semantic colored borders, and clickable Handoff Contracts.
3. **Split Dual-View (`#view-split`)** — Side-by-side operation of two simultaneous workflows with a shared contextual Inspector.
4. **Global Timeline (`#view-timeline`)** — Cross-workflow temporal execution view across all active branches and sandboxes.
