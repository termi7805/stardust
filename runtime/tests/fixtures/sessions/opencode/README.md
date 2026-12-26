Recordings of OpenCode 2.6.7 (`opencode run --standalone --format=json`) with a simulated API on
127.0.0.1 and a made-up key. `resumed.jsonl` and `invalid-key.jsonl` continue the conversation of
`tools.jsonl`; `broken-database.jsonl` tries to continue with a damaged database.

`subagent.jsonl` adds to what `run` says the `{"stardust": …}` lines that the plugin writes to the
error output, in the order in which they arrived.

## Subagents

Tested with the real OpenCode 2.6.7 and `mock.py` (`the_real_program_tells_when_a_subagent_works`).

- Subagents always work in the background: the `subagent` tool ends as soon as the child session
  starts, and that is when `run` tells it. What `run` lacks is the end: there is only
  `background_wait`, without saying which one ends or whether it fails.
- Stardust leaves in `~/.config/opencode/plugins`, inside the isolation, both in sessions and in
  workflows, a plugin (`plugin.js`) that listens to `experimental.job.updated` and writes the end to
  the error output. It needs `--print-logs`: without it, `run` discards that output of the server.
- The same plugin forwards what is shown of each child session: the assignment, the whole texts and
  the tools (name, trimmed data and whether they fail, never their output). What belongs to the main
  session is not forwarded. It may arrive before the call that opens the subagent.
- A subagent that launches another one and does not wait for it ends (`completed`) before the one it
  launched, and speaks again when the result reaches it.
- If the plugin does not load (a `plugin.use` directive, another version), the step starts and ends
  at the same time, as before.
- `opencode acp` also reports the tool as finished when it starts, does not tell the end and answers
  `end_turn` with the subagent still running: what the agent says later arrives outside the turn.
- `opencode serve` with `GET /api/event` gives the same events as the plugin, at the cost of another
  process (about 80 MB), a port and a password.

## Slash commands

Tested with the real OpenCode 2.6.7, without network, against a simulated OpenAI API (`mock.py`, also
used by the test `the_real_program_runs_commands`).

- `opencode run` supports none: they reach the model as text. `opencode acp` does run them, but
  sessions do not use it: with a template command it answers `end_turn` before starting and does not
  tell the errors, and with a subagent running it considers the turn finished. `run` waits for it.
- Own commands (`.opencode/command` and `.opencode/commands`) and skills (`.opencode/skill`,
  `.opencode/skills`, `.claude/skills` and `.agents/skills`): Stardust reads them from the project,
  without leaving it, and sends through `run` the same text that OpenCode would prepare. In a
  template, `@file` has nothing special. The shell pieces run inside the isolation.
- Those with `subtask`, an `agent` other than `build` or a model from another provider are not
  offered, nor those in `opencode.json`. Neither are the built-in ones (`/init`, `/review`,
  `/goal`...).
- `/compact` opens `opencode acp` only for that message. If the summary fails, `acp` also answers
  `end_turn`: the failure goes in `_meta["opencode/compaction"]`. It does not tell what it cost.

## Attachments

Tested in the same way (`the_real_program_shows_images_to_the_model`).

- An image (PNG, JPEG, GIF or WebP) goes with `--file=` and arrives as an image, also with
  `--continue`. OpenCode shrinks it if needed (the 9 MB one arrived as 5 MB) and removes the oldest
  ones if they do not fit.
- `--file` with more than 10 MiB or a missing file is an error, and with a `.txt` it pastes the whole
  content without checking whether it is an image. It silently discards a binary it does not know.
- Without text it answers "You must provide a message": Stardust then sends the list of paths.
- A damaged image gives "Image could not be decoded", and that message is not kept in the
  conversation.
- Everything else goes by path. With `read`, a PDF arrives as a PDF if the model supports them. With
  `--file`, a model that does not support them would only get an error, without knowing where the file
  is.
- If the model does not support images, OpenCode replaces the image with `ERROR: Cannot read "a.png"
  (this model does not support image input). Inform the user.`: it is the model that tells.
