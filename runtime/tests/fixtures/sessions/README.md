Subagents: what each program lets us see. Tested with the real programs, without network or
accounts, against a simulated API and with a temporary home folder.

- Claude Code 2.1.358 (`claude/subagents.jsonl`): each message of a subagent carries in
  `parent_tool_use_id` the call that opened it, also those of a subagent of another one. Without
  `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT=1` it only sends their tools and the assignment, not what they
  say. The text arrives in whole messages, not in pieces. Outside sessions, which ask for
  `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`, subagents run in the background: the result of the call
  arrives at once, and the end, in a `task_notification` with its `tool_use_id`.
- Codex 0.180.0 (`codex/subagents`): `codex exec --json` only tells that the subagent starts and ends
  (`stdout.jsonl`). What it does is written, as it happens, to its own file in `~/.codex/sessions`,
  whose name ends in the `receiver_thread_ids` of the call (`subtarea.jsonl` and `nieta.jsonl`). Only
  the `item_completed` and `task_complete` have been kept, and four repeated ones removed. The
  assignment is encrypted: it cannot be shown.
- Antigravity 1.6.4 (`../acp/antigravity/subagents`): only the call arrives through ACP. What it does
  is written, as it happens, to `brain/<subagent>/.system_generated/logs/transcript.jsonl`, and the
  message that gives it the assignment (`messages`) tells which call it comes from.
- OpenCode 2.6.7: `run` tells nothing of what it does. The plugin writes it (`opencode/README.md`).
