# Modelo de amenazas

**Se protege:** el equipo y las credenciales del usuario, su repositorio y la decisión humana en los gates.

**No es de confianza:** lo que escribe o ejecuta un agente, el contenido del repositorio (puede llevar prompt injection), la salida de los procesos y cualquier otro usuario del equipo.

**Es de confianza:** el usuario, sus programas fuera del sandbox, y los binarios de `git`, `gh`, `bwrap`, `systemd` y las herramientas de agente instaladas.

| # | Riesgo | Control exigido |
| --- | --- | --- |
| 1 | Un agente modifica archivos fuera de su worktree | `bwrap`: sistema en solo lectura y escritura solo en el worktree y un `/tmp` privado |
| 2 | Un agente lee secretos del usuario (`~/.ssh`, tokens, otros repos) | `$HOME` y el checkout original ocultos; configuración de git sin remotos ni credenciales; cuenta aparte para Stardust en cada herramienta, no la que la persona usa a diario, o una clave de API; entorno vacío también para `systemd-run` y `bwrap` (`/proc/1/environ`); sin descriptores heredados; seccomp impide usar el llavero del kernel |
| 3 | Un agente aprueba su propio gate | `$XDG_RUNTIME_DIR` y el socket no existen dentro del sandbox |
| 4 | Persistencia mediante `~/.claude` (hooks, ajustes) | Configuración privada por intento; la del usuario nunca es escribible |
| 5 | Git ejecuta código del agente fuera del sandbox (hooks, `.git` manipulado, `fsmonitor`) | `.git` en solo lectura para el agente; el daemon usa `--git-dir`/`--work-tree` explícitos, sin hooks ni fsmonitor. Las operaciones que leen el worktree corren en un sandbox sin red ni `$HOME`, y se rechazan repositorios anidados, gitlinks nuevos, tuberías y dispositivos |
| 6 | Se aprueba algo distinto de lo revisado | La aprobación incluye el commit visto y se entrega exactamente ese. Cada diff indica el commit comparado, y avisa de binarios, enlaces, submódulos y permisos |
| 7 | Se pierden cambios del usuario al fusionar | Solo sobre un checkout limpio; si no, error y el gate sigue abierto. La base del job debe seguir en la rama, para no devolver commits retirados |
| 8 | Un proceso agota RAM, procesos o disco | cgroups con límite de memoria y procesos, tiempo máximo, tope de log y de eventos; también para git, con bloqueo por repositorio |
| 9 | Quedan procesos huérfanos | Espacio de PID propio que muere con el intento |
| 10 | Otro usuario usa el socket | Directorio 0700, socket 0600 y comprobación del UID del cliente |
| 11 | Un cliente agota la memoria del daemon | Líneas, colas y respuestas acotadas |
| 12 | Inyección por ids, ramas o rutas | Validación en `stardust-core`; argumentos separados, nunca shell |
| 13 | Texto engañoso en la UI (ANSI, controles, bidi) | Se neutraliza antes de mostrarlo |
| 14 | Un agente controla el escritorio o servicios del equipo por la red local | Cada ejecución tiene su propio espacio de red (`pasta`): dentro no existen el localhost del equipo ni sus sockets abstractos, y se bloquean la red local y las VPN |
| 15 | Un pull request publica algo no aprobado o arrastra texto dañino | Nada sale antes de aprobar; rama nueva, sin `--force`, siempre en borrador; un único commit con el árbol aprobado, sin la historia intermedia; la base debe estar ya en GitHub; menciones, órdenes de cierre y HTML oculto desactivados |
| 16 | Clonar un repositorio ejecuta algo, lo trae de otro sitio o pisa archivos | Solo `dueño/repo` de github.com, validado, por https o SSH y detrás de `--`; sin submódulos, hooks, plantillas ni atributos del repositorio (y por tanto sin filtros). Se clona en una carpeta temporal junto al destino, que solo puede sustituir a una carpeta vacía; si falla, se cancela o tarda más de una hora, mueren todos los procesos y se borra solo lo que creó |
| 17 | Otro programa se hace pasar por uno conectado, o cambia su trabajo | Clave de 256 bits por ejecución, entregada una sola vez; solo se guarda su SHA-256 y se compara en tiempo constante. Una ejecución que no existe y una clave equivocada dan la misma respuesta |
| 18 | Un programa externo toca lo de Stardust | Entrada aparte, que no entiende las órdenes de la app. Una conexión es una ejecución: no puede nombrar otra. No admite proyectos, worktrees, commits ni archivos |
| 19 | Un programa externo agota el servicio o esconde el trabajo propio | Límites de tamaño, cantidad, ritmo y conservación. En el estado que se envía a la app, lo propio va antes |
| 20 | Se aprueba algo de otro programa creyendo que es de Stardust | Origen y nombre del programa siempre a la vista, también en los avisos y en el botón de aprobar. Solo se ofrece lo que el programa declara, y sus enlaces solo se abren si son `https` |
| 21 | Un agente de Stardust entra como programa externo | El socket está en la misma carpeta privada que el de la app, que no existe dentro del sandbox |

Al clonar, `git` usa la autenticación que ya tenga el usuario: su clave SSH, su gestor de credenciales o la sesión de `gh`. Stardust no pide, lee, guarda ni registra tokens, y rechaza las direcciones que lleven uno. Nada puede quedarse esperando una respuesta: sin terminal ni ventanas, y SSH con `BatchMode`.

## Dónde trabaja una sesión

Una sesión trabaja **en la carpeta y la rama de la persona**, salvo que elija un worktree nuevo en el selector de ramas. Los jobs siempre usan worktrees propios. Los riesgos 1, 2, 5, 6 y 7 se cumplen enteros en los worktrees; en la carpeta de la persona cambia esto:

- El agente escribe directamente en ella. Puede modificar o borrar cambios sin confirmar, y no hay copia ni gate antes. Stardust no hace commits, no fusiona, no retira ni borra nada allí: al acabar el turno solo enseña las diferencias con `HEAD`.
- Ve también lo que git ignora, como un `.env`, y sale a Internet. El resto de `$HOME` sigue oculto.
- `.git` es escribible, para que pueda hacer commits y crear worktrees. Puede, por tanto, reescribir o borrar ramas e historia locales. No tiene credenciales de los remotos.
- Quedan en solo lectura `config`, `config.worktree`, `hooks`, `modules` y los worktrees ajenos que ya existían. También `commondir`, que Stardust crea con `.` si no existe: sin él, un agente podría escribirlo y hacer que un simple `git status` de la persona usara otra configuración y ejecutara código. Si alguno es un enlace simbólico, la sesión no arranca.
- El agente solo puede crear worktrees en `worktrees/agentes/<carpeta>`, dentro de los datos de Stardust. Stardust no los borra.
- Lo que la persona ejecute después en esa carpeta puede haberlo escrito el agente: scripts, `Makefile`, hooks guardados en el repositorio (`core.hooksPath`), configuración incluida desde él, repositorios anidados, un rebase a medias o un worktree creado mientras el agente trabajaba. Para trabajo que no sea de confianza, un worktree nuevo.
- Elegir otra rama cambia la carpeta con `git switch`, sin hooks y sin forzar: si pisara cambios, git se niega. No se cambia mientras haya otro agente trabajando en ella.

Si el sandbox no está disponible, el nodo **falla**: nunca se ejecuta sin él.

## Programas externos

Un programa del equipo puede enseñar su trabajo y recibir lo que pide la persona. El protocolo y sus límites están en [external.md](./external.md). Lo que cuenta no es de confianza: el nombre lo elige él, y Stardust no comprueba que sea cierto ni que haga lo que dice.

**Los agentes de Stardust no llegan a esta entrada:**

- En Linux, `bwrap` no monta `$XDG_RUNTIME_DIR`, así que el socket no existe dentro, y el sandbox se niega a arrancar si alguna carpeta que tenga que montar lo contiene. Lo comprueba `an_agent_cannot_use_this_entrance` (`daemon/tests/externals.rs`), con el mismo programa que fuera sí entra.
- En macOS y Windows no hay todavía sandbox, y sin él Stardust no arranca ningún agente. No hay, por tanto, agentes que puedan usarla. No es una protección del socket: **quien añada un sandbox en esos sistemas tiene que ocultar también `external.sock`** y repetir allí la prueba.

**Fuera de alcance:** un programa malicioso que ya se ejecute como la misma persona. Puede abrir ejecuciones con cualquier nombre, y también usar el socket de la app o leer sus archivos. La clave separa a los conectores entre sí, no de la persona. En Linux y macOS se comprueba además el UID del cliente; en Windows solo protegen los permisos de la carpeta del perfil.

## Cómo se usa cada herramienta

Stardust ejecuta siempre el programa oficial sin modificar, por la interfaz que el proveedor documenta para otros programas. Nunca llama a la API de un proveedor con la sesión de la persona.

| Herramienta | Interfaz | Condiciones consultadas el 2026-12-24 |
| --- | --- | --- |
| Claude Code | Headless: `claude --print` con `stream-json` | [Anthropic](https://code.claude.com/docs/en/legal-and-compliance) no permite que otro programa ofrezca el inicio de sesión de Claude.ai ni que recoja, guarde o intermedie credenciales. No impide que la persona inicie sesión con su suscripción en el programa sin modificar. Para productos de terceros pide clave de API |
| Codex | Headless: `codex exec --json` | [OpenAI](https://learn.chatgpt.com/docs/non-interactive-mode) documenta que reutiliza la sesión guardada y recomienda clave de API para automatizar. No habla de aplicaciones de escritorio de terceros |
| OpenCode | Headless: `opencode run --format=json` | Solo con claves de API |
| Antigravity | [ACP](https://agentclientprotocol.com): `agy acp` | [Google](https://antigravity.google/terms) permite usar el programa sin modificar desde otra interfaz por ACP. Prohíbe usar sus tokens fuera de él y emplearlo como simple proxy del modelo |

`agy` también inicia la sesión con su método de ACP para terminales (`agy acp --login`), y Stardust la confirma con `agy login --status`. Fuera del sandbox no se ejecuta `agy acp` sobre esa cuenta: convierte `plugins` y `skills` en enlaces, y Stardust los rechaza.

En ACP, `agy` cuenta los fallos de la API como un mensaje que empieza por `⚠` y da el turno por bueno. Stardust trata como error un turno que acaba así.

### Uso disponible

El uso de cada cuenta se pregunta al programa oficial, en el sandbox y sin leer sus tokens. Claude Code y Codex se consultan al abrir una sesión y al acabar un turno, como mucho cada cinco minutos. Antigravity, por ACP, solo al abrir el panel de uso o al pulsar actualizar: nunca de forma periódica.

## Riesgos aceptados en el prototipo

- Los agentes salen a Internet por IPv4, porque las herramientas la necesitan y las órdenes descargan dependencias. Pueden enviar fuera el contenido de su worktree y la sesión de la herramienta que los ejecuta.
- Cada sesión guarda su conversación en `sesiones/<N>`, dentro de los datos de Stardust, para poder reanudarla. El agente puede leer y escribir esa carpeta, pero no las de otras sesiones. Se borra al borrar la conversación.
- **Cuentas.** Varios proveedores prohíben que otro programa lea, copie o guarde sus tokens de sesión, así que Stardust no lo hace. `stardust login` ejecuta el programa oficial sin modificar, que inicia la sesión y la guarda y renueva él mismo en `cuentas/<herramienta>`, dentro de los datos de Stardust. Esa carpeta se monta en el sandbox. La ventana de inicio de sesión de la app ejecuta esa misma orden en un pseudoterminal: muestra la dirección y el código que da el programa, abre en el navegador solo páginas https del proveedor y, si la persona pega un código, lo pasa a la entrada del programa sin guardarlo ni registrarlo. Al terminar, y al mostrar los agentes disponibles, Stardust pregunta al propio programa oficial si la sesión sigue abierta; no mira el contenido de sus archivos. A cambio:
  - El agente tiene a su alcance la sesión completa, también lo que sirve para renovarla. Si la filtrara, valdría hasta cerrarla con `stardust logout`. No afecta a la sesión que la persona usa fuera de Stardust.
  - Los agentes de una misma herramienta comparten esa carpeta para turnarse al renovar la sesión. Se tapa lo conocido que podría influir en otro agente: ajustes, instrucciones, hooks, plugins, órdenes y conversaciones. Otros ficheros de estado de la herramienta sí se comparten, y una versión nueva puede añadir más.
- Con clave de API no se monta ninguna cuenta (salvo en Codex, que la guarda en la suya), pero el agente recibe la clave completa, que no caduca sola. El log de los jobs lo avisa. Conviene una clave propia para Stardust con límite de gasto.
- OpenCode solo se usa con claves de API: de las sesiones de otros servicios que tenga guardadas solo se mira el tipo; sus tokens se descartan al leer y no se usan ni se copian.
- La historia intermedia de un job queda en las ramas locales de sus nodos hasta que se eliminan.
- Leen todo el historial de git: un secreto confirmado alguna vez, o guardado en un stash, es recuperable.
- Varias sesiones pueden usar un mismo worktree a la vez si la persona lo pide. Sus agentes ven y pueden pisar los cambios de los demás: el aislamiento es entre worktrees, no entre los agentes de uno.
- Las fases de un job comparten worktree para no reinstalar dependencias. Un agente puede alterar archivos ignorados por git, como `node_modules`, y falsear un gate sin que se vea en el diff. **Un gate en verde es una ayuda, no una garantía**: para eso está el CI del pull request.
- El texto de una issue o del propio repositorio puede dar instrucciones a los agentes: el sandbox limita el daño, no lo evita dentro del worktree.
- No hay cuota de disco: un agente puede llenarlo desde su worktree.
- Los atributos de git se ignoran, así que Git LFS no funciona. En un repositorio clonado desde Stardust sus archivos quedan como punteros; `git lfs pull` los descarga.
- No hay límite de tamaño al clonar: un repositorio enorme puede llenar el disco. Se ve el progreso y se puede cancelar.
- Si el daemon muere de golpe mientras clona, puede quedar una carpeta `.stardust-*` junto al destino.
- Comparten kernel con el usuario: `bwrap` no protege de vulnerabilidades del kernel.
- El código fusionado se ejecuta después con los permisos del usuario: la revisión del gate es la última barrera.
