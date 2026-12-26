Subagentes: qué deja ver cada programa. Probado con los programas reales, sin red ni cuentas, contra
una API simulada y con una carpeta personal temporal.

- Claude Code 2.1.358 (`claude/subagents.jsonl`): cada mensaje de un subagente lleva en
  `parent_tool_use_id` la llamada que lo abrió, también los de un subagente de otro. Sin
  `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT=1` solo manda sus herramientas y el encargo, no lo que dice. El
  texto llega por mensajes enteros, no a trozos. Fuera de las sesiones, que piden
  `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`, los subagentes van en segundo plano: el resultado de la
  llamada llega al momento, y el final, en un `task_notification` con su `tool_use_id`.
- Codex 0.180.0 (`codex/subagents`): `codex exec --json` solo dice que el subagente empieza y acaba
  (`stdout.jsonl`). Lo que hace queda, según pasa, en su propio archivo de `~/.codex/sessions`, cuyo
  nombre acaba en el `receiver_thread_ids` de la llamada (`subtarea.jsonl` y `nieta.jsonl`). Solo se
  han dejado los `item_completed` y `task_complete`, y se han quitado cuatro repetidos. El encargo va
  cifrado: no se puede enseñar.
- Antigravity 1.6.4 (`../acp/antigravity/subagents`): por ACP solo llega la llamada. Lo que hace
  queda, según pasa, en `brain/<subagente>/.system_generated/logs/transcript.jsonl`, y el mensaje con
  el que se le encarga (`messages`) dice de qué llamada viene.
- OpenCode 2.6.7: `run` no cuenta nada de lo que hace. Lo escribe el complemento
  (`opencode/README.md`).
