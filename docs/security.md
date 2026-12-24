# Modelo de amenazas

**Se protege:** el equipo y las credenciales del usuario, su repositorio y la decisión humana en los gates.

**No es de confianza:** lo que escribe o ejecuta un agente, el contenido del repositorio (puede llevar prompt injection), la salida de los procesos y cualquier otro usuario del equipo.

**Es de confianza:** el usuario, sus programas fuera del sandbox, y los binarios de `git`, `claude`, `bwrap` y `systemd`.

| # | Riesgo | Control exigido |
| --- | --- | --- |
| 1 | Un agente modifica archivos fuera de su worktree | `bwrap`: sistema en solo lectura y escritura solo en el worktree y un `/tmp` privado |
| 2 | Un agente lee secretos del usuario (`~/.ssh`, tokens, otros repos) | `$HOME` y el checkout original ocultos; configuración de git sin remotos ni credenciales; copia mínima de la sesión de Claude; entorno construido desde cero |
| 3 | Un agente aprueba su propio gate | `$XDG_RUNTIME_DIR` y el socket no existen dentro del sandbox |
| 4 | Persistencia mediante `~/.claude` (hooks, ajustes) | Configuración privada por intento; la del usuario nunca es escribible |
| 5 | Git ejecuta código del agente fuera del sandbox (hooks, `.git` manipulado, `fsmonitor`) | `.git` en solo lectura para el agente; el daemon usa `--git-dir`/`--work-tree` explícitos, sin hooks ni fsmonitor |
| 6 | Se aprueba algo distinto de lo revisado | La aprobación incluye el commit visto y se fusiona exactamente ese |
| 7 | Se pierden cambios del usuario al fusionar | Solo sobre un checkout limpio; si no, error y el gate sigue abierto |
| 8 | Un proceso agota RAM, procesos o disco | cgroups con límite de memoria y procesos, tiempo máximo y tope de log |
| 9 | Quedan procesos huérfanos | Espacio de PID propio que muere con el intento |
| 10 | Otro usuario usa el socket | Directorio 0700, socket 0600 y comprobación del UID del cliente |
| 11 | Un cliente agota la memoria del daemon | Líneas, colas y respuestas acotadas |
| 12 | Inyección por ids, ramas o rutas | Validación en `stardust-core`; argumentos separados, nunca shell |
| 13 | Texto engañoso en la UI (ANSI, controles, bidi) | Se neutraliza antes de mostrarlo |
| 14 | Un agente controla el escritorio por el socket abstracto de X11 | Landlock impide conectar a sockets abstractos ajenos (Linux ≥ 6.12) |

Si el sandbox no está disponible, el nodo **falla**: nunca se ejecuta sin él.

## Riesgos aceptados en el prototipo

- Los agentes tienen red: Claude la necesita y las órdenes suelen descargar dependencias. Un agente puede enviar fuera el contenido de su worktree y su credencial de Claude.
- Alcanzan los servicios TCP de localhost, como bases de datos de desarrollo.
- Leen todo el historial de git: un secreto confirmado alguna vez, o guardado en un stash, es recuperable.
- No hay cuota de disco: un agente puede llenarlo desde su worktree.
- Los atributos de git se ignoran, así que Git LFS no funciona.
- Comparten kernel con el usuario: `bwrap` no protege de vulnerabilidades del kernel.
- El código fusionado se ejecuta después con los permisos del usuario: la revisión del gate es la última barrera.
