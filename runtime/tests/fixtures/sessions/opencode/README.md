Grabaciones de OpenCode 2.6.7 (`opencode run --standalone --format=json`) con una API simulada en
127.0.0.1 y una clave inventada. `resumed.jsonl` e `invalid-key.jsonl` continúan la conversación de
`tools.jsonl`; `broken-database.jsonl` intenta continuar con una base de datos dañada.

## Slash commands

Probado con OpenCode 2.6.7 real, sin red, contra una API de OpenAI simulada (`mock.py`, que también
usa la prueba `the_real_program_runs_commands`).

- `opencode run` no admite ninguno: llegan al modelo como texto. `opencode acp` sí los ejecuta, pero
  las sesiones no lo usan: con un comando de plantilla contesta `end_turn` antes de empezar y no
  cuenta los errores, y con un subagente en marcha da el turno por terminado. `run` lo espera.
- Comandos propios (`.opencode/command` y `.opencode/commands`) y skills (`.opencode/skill`,
  `.opencode/skills`, `.claude/skills` y `.agents/skills`): Stardust los lee del proyecto, sin salir
  de él, y manda por `run` el mismo texto que prepararía OpenCode. En una plantilla `@fichero` no
  tiene nada especial. Los trozos con shell se ejecutan dentro del aislamiento.
- No se ofrecen los que llevan `subtask`, un `agent` distinto de `build` o un modelo de otro
  proveedor, ni los de `opencode.json`. Tampoco los integrados (`/init`, `/review`, `/goal`...).
- `/compact` abre `opencode acp` solo para ese mensaje. Si el resumen falla, `acp` también contesta
  `end_turn`: el fallo va en `_meta["opencode/compaction"]`. No dice lo que ha costado.
