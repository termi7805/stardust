Lo que responde `agy acp` 1.6.4 real, sin red ni sesión, contra una API de Gemini simulada
(`GOOGLE_GEMINI_BASE_URL`). Se han quitado los avisos `available_commands_update` y
`session_info_update`, y se ha recortado la lista de modelos.

`commands.jsonl`: un `available_commands_update` recortado a dos comandos, uno sin descripción. No
es una grabación: está escrito a mano con el formato que manda agy.

`subagents.jsonl`: dos `invoke_subagent` que agy da por completados al instante aunque sigan
trabajando. No avisa de cuándo acaba cada uno, pero no cierra el turno hasta que acaban todos.

`commands-run.jsonl`: un mensaje normal, `/usage`, `/compact`, `/plan`, `/goal`, `/grill-me` y la
respuesta a su pregunta. La API simulada pide las herramientas `write_file` y `ask_question` y parte
en dos la marca con la que se cierra `/goal`. Se han quitado además los `usage_update` y el campo
`args`, igual a `rawInput`, y se ha cambiado la carpeta personal por `/casa`. `/compact` no manda
ningún texto y la pregunta se queda en `pending` hasta el mensaje siguiente, que es su respuesta.

Comandos de agy que Stardust no ofrece:
- `/browser` maneja el Chrome abierto de la persona, que no se ve desde el aislamiento: al subagente
  le faltan sus herramientas.
- `/schedule` no cabe en un turno. Un temporizador lo deja abierto hasta que salta; una tarea
  periódica independiente sigue consultando al modelo con el turno ya cerrado.

Archivos adjuntos (`rojo.png` y `hoja.pdf`, inventados): agy pasa al modelo como `inlineData` las
imágenes de los bloques `image` y los PDF de los `resource`. Los guarda en
`~/.gemini/antigravity-cli/brain`: si falta esa carpeta al reanudar, desaparecen de la conversación.
Rechaza con el error -32602, sin apuntar el mensaje, lo dañado y lo que pasa de 20 MB. Si es la API
quien rechaza el mensaje, agy lo deja en la conversación y lo vuelve a mandar en los siguientes.
