Lo que responde `agy acp` 1.6.4 real, sin red ni sesión, contra una API de Gemini simulada
(`GOOGLE_GEMINI_BASE_URL`). Se han quitado los avisos `available_commands_update` y
`session_info_update`, y se ha recortado la lista de modelos.

`commands.jsonl`: un `available_commands_update` recortado a dos comandos, uno sin descripción. No
es una grabación: está escrito a mano con el formato que manda agy.

`subagents.jsonl`: dos `invoke_subagent` que agy da por completados al instante aunque sigan
trabajando. No avisa de cuándo acaba cada uno, pero no cierra el turno hasta que acaban todos.
