What the real `agy acp` 1.6.4 answers, without network or session, against a simulated Gemini API
(`GOOGLE_GEMINI_BASE_URL`). The `available_commands_update` and `session_info_update` notices have
been removed, and the list of models has been cut.

`commands.jsonl`: an `available_commands_update` cut to two commands, one without a description. It
is not a recording: it is written by hand in the format that agy sends.

`subagents.jsonl`: two `invoke_subagent` that agy reports as completed at once although they are
still working. It does not tell when each one ends, but it does not close the turn until all have.

`commands-run.jsonl`: a normal message, `/usage`, `/compact`, `/plan`, `/goal`, `/grill-me` and the
answer to its question. The simulated API asks for the `write_file` and `ask_question` tools and
splits in two the mark that closes `/goal`. The `usage_update` and the `args` field, equal to
`rawInput`, have also been removed, and the home folder has been changed to `/casa`. `/compact` sends
no text, and the question stays `pending` until the next message, which is its answer.

Commands of agy that Stardust does not offer:
- `/browser` drives the person's open Chrome, which cannot be seen from the isolation: the subagent
  lacks its tools.
- `/schedule` does not fit in a turn. A timer keeps it open until it fires; an independent periodic
  task keeps querying the model with the turn already closed.

Attached files (`rojo.png` and `hoja.pdf`, made up): agy passes to the model as `inlineData` the
images of the `image` blocks and the PDFs of the `resource` ones. It keeps them in
`~/.gemini/antigravity-cli/brain`: if that folder is missing on resuming, they disappear from the
conversation. It rejects with error -32602, without recording the message, what is damaged and what
exceeds 20 MB. If it is the API that rejects the message, agy leaves it in the conversation and sends
it again in the following ones.
