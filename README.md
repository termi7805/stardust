# project-stardust

**Agentic Development Environment (ADE)** designed for orchestrating multiple concurrent AI workflows across isolated git worktrees.

## Prototipo funcional (Linux)

Programa nativo en Rust: `stardustd` ejecuta los jobs en segundo plano, `stardust-app` es la ventana y `stardust` la terminal. Cada job sigue estas fases, en su propio worktree y dentro de un sandbox:

Contexto → Preflight → Implementar → Gate → Revisión → Ajustes → Gate final → Aprobación

Los agentes pueden ser Claude Code, Codex, OpenCode o Antigravity (`agy`). Al aprobar, se fusiona en local o se abre un pull request en borrador.

```sh
scripts/setup-toolchain.sh                      # Rust, dentro del repositorio
scripts/cargo build --release -p stardustd -p stardust-app
target/release/stardust-app                     # arranca el daemon si hace falta
target/release/stardust backends                # agentes disponibles
target/release/stardust clone dueño/repo        # clona de GitHub y crea el proyecto
```

Otros programas pueden enseñar aquí su trabajo y recibir tus decisiones con `stardust report`, incluso desde un script de shell: [`docs/external.md`](./docs/external.md).

Un proyecto nuevo sale de una carpeta del equipo o de GitHub. Al clonar se usa la autenticación que ya tenga `git` (SSH, su gestor de credenciales o `gh auth login`); Stardust nunca pide un token. Los archivos de Git LFS quedan como punteros hasta ejecutar `git lfs pull`.

Requiere `git`, `bwrap`, `pasta` (paquete `passt`), `iproute2`, `util-linux` y systemd de usuario; `gh` con sesión para issues y pull requests. Cada herramienta necesita su propia sesión para Stardust: se inicia desde Ajustes, desde el menú de agentes o con `stardust login claude|codex|agy`, y admite `--api-key`. Antes de usarlo con un repositorio importante, lee los [riesgos aceptados](./docs/security.md#riesgos-aceptados-en-el-prototipo). Decisiones de arquitectura: [`docs/adr`](./docs/adr).

### Instalar y actualizar

| Sistema | Guion, en ese sistema | Resultado en `dist/` | Estado |
|---|---|---|---|
| Linux (Debian, Ubuntu y derivados) | `packaging/linux.sh` | `stardust_<versión>_<arquitectura>.deb` | Funciona |
| macOS | `packaging/macos.sh` | `.dmg` sin firmar | Sin probar en un equipo real; aún no puede ejecutar agentes |
| Windows | `packaging/windows.ps1` | Instalador `.exe` sin firmar | Sin probar en un equipo real; aún no puede ejecutar agentes |

Los guiones usan el Rust del repositorio (`CARGO` elige otro) y la fecha del último commit, para que el mismo código dé el mismo paquete de Linux. Los de macOS y Windows no están firmados y su nombre lo dice: el sistema avisa al abrirlos.

```sh
sudo apt install ./dist/stardust_0.1.0_amd64.deb    # instala y también actualiza
scripts/test-update anterior.deb nuevo.deb # comprueba, sin instalar, que se conserva todo
```

Actualizar o desinstalar no toca las sesiones, los ajustes ni las cuentas, que están fuera del programa: `~/.local/share/stardust` y `~/.local/state/stardust` en Linux, `~/Library/Application Support/stardust` en macOS y `%LOCALAPPDATA%\stardust` en Windows. En Linux y macOS, el servicio anterior sigue en marcha hasta que se reinicia: desde Ajustes o con `stardust shutdown`.

`scripts/icons` rehace los iconos de macOS y Windows a partir de `app/icons/app.svg`.

| Carpeta | Qué es |
|---|---|
| `app/` | La ventana (GPUI) y sus tokens de diseño |
| `daemon/` | `stardustd`, que guarda el estado y dirige el trabajo, y la terminal `stardust` |
| `runtime/` | Git, sandbox, GitHub y las herramientas de agente |
| `core/` | Dominio y protocolo, sin E/S |
| `system/` | Lo propio de cada sistema: Linux, macOS y Windows |
| `packaging/` | Los paquetes e instaladores de cada sistema |
| `texts/` | Los textos visibles, con un catálogo por idioma (`es.rs` y `en.rs`) |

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
