# ADR 0001: Rust, GPUI y daemon separado

- **Estado:** propuesto (se acepta al fusionarlo en `main`)
- **Fecha:** 2026-12-24

## Contexto

Stardust es un ADE de escritorio que orquesta varios workflows de agentes en worktrees de git aislados. Agentes, builds y tests compiten por la RAM y la CPU del mismo equipo, así que la prioridad es que **Stardust gaste lo mínimo y deje el resto a los worktrees**. El equipo de referencia tiene 7,6 GB de RAM y gráfica integrada.

Debe ser un programa nativo, sin navegador ni webview. El prototipo de `docs/prototype/` define el aspecto y la UX, no la tecnología.

## Decisión

1. **Rust** para todo el producto.
2. **GPUI** para la interfaz, con la versión fijada. Requiere Rust ≥ 1.100, que se fijará en `rust-toolchain.toml`.
3. **Dos procesos y un núcleo compartido:**

| Crate | Responsabilidad | No debe |
| --- | --- | --- |
| `stardust-core` | Dominio, máquina de estados y reglas de planificación | Hacer E/S ni depender de GPUI |
| `stardustd` | Agentes, worktrees, límites de recursos y persistencia | Depender de la UI |
| `stardust-app` | Ventana GPUI: muestra el estado y envía órdenes | Ser dueña del estado de los workflows |

4. **Socket Unix** entre app y daemon, con un protocolo versionado y accesible solo para el usuario. Cerrar la ventana libera su memoria y los workflows continúan.
5. **SQLite** para estado y eventos. La salida extensa de los agentes va a ficheros y la app carga solo lo visible.
6. **Linux primero.** Los límites por worktree usarán cgroups v2 y el aislamiento, `bubblewrap`.
7. **Planificación según recursos libres**, no solo por un número fijo de slots.

## Presupuesto de recursos

| Componente | Objetivo | Estado |
| --- | --- | --- |
| `stardustd` en reposo | < 30 MB y ~0 % de CPU | Por validar |
| `stardust-app` en reposo | < 150 MiB, GPU incluida, y < 1 % de un núcleo | El spike cumple; falta la app real |
| `stardust-app` en uso | 60 fps, o 30 en modo ahorro | El spike cumple; falta la app real |

## Evidencia

El spike de GPUI (rama `spike/gpui`, commit `851c56c`) movió un DAG de 6 nodos y un log de 100.000 líneas en una Intel HD 630:

- 60 fps al arrastrar y al hacer scroll; 24–28 % y 43–45 % de un núcleo, respectivamente.
- 0,7–0,8 % de un núcleo en reposo.
- 97 MiB de PSS más 44 MiB reservados en la GPU, que pueden solaparse en parte.

La interacción fue simulada. No se midieron logs en vivo de varios agentes, Wayland ni sesiones largas. Tampoco se ha compilado aún con Rust 1.100: se usó 1.99.1 con un ajuste temporal.

## Alternativas descartadas

- **TypeScript con UI web:** desarrollo más rápido, pero más consumo y no es un programa nativo.
- **Electron o Tauri:** dependen de Chromium o de un webview.
- **egui:** rápido para prototipar, pero exige más trabajo para lograr un acabado y un editor de texto pulidos.
- **iced:** es el plan B si GPUI falla; habría que construir más piezas propias de un IDE. No se ha medido.
- **Un solo proceso:** más simple, pero cerrar la ventana detendría los workflows o mantendría ocupada su memoria.

## Consecuencias

- El daemon se puede desarrollar y probar sin interfaz, y un fallo de la app no detiene los workflows.
- Hay que mantener un protocolo y gestionar el arranque, la reconexión y las versiones distintas entre app y daemon.
- GPUI es pre-1.0: habrá cambios incompatibles al actualizar. Su uso queda limitado a `stardust-app`.
- Compilar desde cero tarda unos 10 minutos en el equipo de referencia.
- GPUI es Apache-2.0, pero otros crates de Zed son GPL: hay que revisar la licencia antes de reutilizar cualquiera.
- El HTML y el CSS del prototipo no se reutilizan. Los tokens del prototipo están ahora en `app/tokens.json`, que es la fuente y genera constantes de Rust, por lo que hay que cambiar el criterio de la issue #1 que pide variables CSS.

## Cuándo revisarla

- La app real supera el presupuesto y no se corrige con optimización.
- Los logs en vivo de 8 agentes no mantienen una interacción fluida.
- Actualizar GPUI cuesta más que migrar a iced.

## Fuera de este ADR

Modelo de dominio, formato del protocolo, integración con los agentes, terminal, editor de código y soporte de macOS o Windows.
