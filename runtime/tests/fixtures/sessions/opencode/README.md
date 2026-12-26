Grabaciones de OpenCode 2.6.7 (`opencode run --standalone --format=json`) con una API simulada en
127.0.0.1 y una clave inventada. `resumed.jsonl` e `invalid-key.jsonl` continúan la conversación de
`tools.jsonl`; `broken-database.jsonl` intenta continuar con una base de datos dañada.

`subagent.jsonl` añade a lo que dice `run` las líneas `{"stardust": …}` que el complemento escribe en
la salida de errores, en el orden en que llegaron.

## Subagentes

Probado con OpenCode 2.6.7 real y `mock.py` (`the_real_program_tells_when_a_subagent_works`).

- Los subagentes trabajan siempre en segundo plano: la herramienta `subagent` acaba en cuanto arranca
  la sesión hija, y `run` lo cuenta entonces. Lo que falta en `run` es el final: solo hay
  `background_wait`, sin decir cuál acaba ni si falla.
- Stardust deja en `~/.config/opencode/plugins`, dentro del aislamiento, tanto en las sesiones como
  en los workflows, un complemento
  (`plugin.js`) que escucha `experimental.job.updated` y escribe el final en la salida de errores.
  Necesita `--print-logs`: sin él, `run` descarta esa salida del servidor.
- El mismo complemento reenvía lo que se enseña de cada sesión hija: el encargo, los textos enteros
  y las herramientas (nombre, datos recortados y si fallan, nunca su salida). Lo de la sesión
  principal no se reenvía. Puede llegar antes que la llamada que abre el subagente.
- Un subagente que lanza otro y no lo espera acaba (`completed`) antes que el suyo, y sigue hablando
  cuando le llega el resultado.
- Si el complemento no carga (una directiva `plugin.use`, otra versión), el paso empieza y acaba a la
  vez, como antes.
- `opencode acp` también da la herramienta por terminada al arrancar, no avisa del final y contesta
  `end_turn` con el subagente en marcha: lo que dice después el agente llega fuera del turno.
- `opencode serve` con `GET /api/event` da los mismos eventos que el complemento, a cambio de otro
  proceso (unos 80 MB), un puerto y una contraseña.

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

## Adjuntos

Probado igual (`the_real_program_shows_images_to_the_model`).

- Una imagen (PNG, JPEG, GIF o WebP) va con `--file=` y llega como imagen, también con `--continue`.
  OpenCode la reduce si hace falta (la de 9 MB llegó en 5 MB) y quita las más antiguas si no caben.
- `--file` con más de 10 MiB o un archivo que falta es un error, y con un `.txt` pega el contenido
  entero sin mirar si es una imagen. Un binario que no conoce lo descarta sin decirlo.
- Sin texto contesta «You must provide a message»: Stardust manda entonces la lista de rutas.
- Una imagen dañada da «Image could not be decoded», y ese mensaje no se guarda en la conversación.
- Lo demás va por ruta. Con `read`, un PDF llega como PDF si el modelo los admite. Con `--file`, un
  modelo que no los admite solo recibiría un error, sin saber dónde está el archivo.
- Si el modelo no admite imágenes, OpenCode cambia la imagen por «ERROR: Cannot read "a.png" (this
  model does not support image input). Inform the user.»: es el modelo quien avisa.
