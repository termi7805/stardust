crate::catalog::catalog! {
    job {
        queued = "Pendiente";
        running = "En marcha";
        checkpoint = "Por revisar";
        completed = "Terminado";
        asks = "Pregunta";
        failed = "Fallido";
    }

    phase {
        queued = "Pendiente";
        running = "En marcha";
        checkpoint = "Por revisar";
        verified = "Hecha";
        asks = "Pregunta";
        rejected = "Rechazada";
        failed = "Fallida";
    }

    cli {
        usage = "\
Uso: stardust <orden>

  list                               lo que te necesita, y todos los jobs
  run --repo R --base B --name N (--task T | --issue N) [--check CMD]
      [--setup CMD] [--engine claude|codex|opencode|agy] [--model M] [--pr]
                                     lanza un job: contexto → implementar → gate →
                                     revisión → ajustes → gate final → aprobación
                                     (con --issue, --name es opcional; con --pr, al
                                     aprobar se abre un pull request en borrador)
  new <spec.json>                    crea un job a medida
  answer JOB NODO TEXTO               responde a las preguntas de un agente
  approve JOB NODO [--yes]            revisa y aprueba (si es la salida, entrega)
  reject JOB NODO MOTIVO
  retry JOB NODO
  cancel JOB                          detiene lo que esté en marcha; se puede reintentar
  discard JOB [--yes]                olvida el job y borra su trabajo sin entregar
  log JOB NODO
  diff JOB NODO
  clone REPO [CARPETA] [--name N]    clona de GitHub (dueño/repo o su dirección) y crea
                                     el proyecto; por defecto, en ./repo
  backends                           herramientas de agente disponibles
  login claude|codex|agy [opciones]  inicia sesión con el programa oficial; las opciones son
                                     las suyas (con --api-key, usa una clave de API)
  logout claude|codex|agy            la borra
  events                             últimos eventos y los que vayan llegando
  pause | resume                     detiene o reanuda el lanzamiento de nodos
  shutdown                           apaga el daemon
";
        done = "hecho";
        ready = "lista";
        confirm(question) = "{question} [s/N] ";
        yes = "s S si sí";
        bad_command = "orden no válida";
        bad_job(job) = "job no válido: {job}";
        no_job(job) = "no existe {job}";
        bad_spec = "spec no válido";
        cannot_read(file) = "no se puede leer {file}";
        unexpected_command = "orden inesperada";
        unexpected_reply = "respuesta inesperada";
        unexpected_greeting = "saludo inesperado de stardustd";
        disconnected = "stardustd cerró la conexión";
        cannot_connect(path) = "no se puede conectar con stardustd en {path}";
        foreign_socket = "el socket pertenece a otro usuario";
        no_runtime_dir = "XDG_RUNTIME_DIR no está definido";
        other_protocol(theirs, ours) = "stardustd usa el protocolo {theirs} y este cliente el {ours}: apágalo con «stardust shutdown» y vuelve a abrirlo";
        diff_cut = "el diff es demasiado grande y se ha cortado";
    }

    cli_run {
        unknown_flag(flag) = "opción desconocida: {flag}";
        no_value(flag) = "falta el valor de {flag}";
        missing(flag) = "falta {flag}";
        bad_issue = "--issue debe ser un número";
        task_or_issue = "indica --task o --issue, uno de los dos";
        no_check = "falta --check, y el proyecto no tiene comprobación";
        no_task = "falta la tarea";
        cannot_open_repo = "no se puede abrir --repo";
        unknown_tool(tool) = "herramienta desconocida: {tool} (usa claude, codex, opencode o agy)";
    }

    cli_login {
        unknown_tool(tool) = "no conozco {tool}: usa claude, codex o agy";
        key_prompt = "Clave de API: ";
        key_saved = "Guardada.";
        key_rejected = "Codex no ha aceptado la clave";
        no_input = "sin entrada";
        notice(tool) = "\
Inicias sesión en {tool} para los agentes de Stardust, aparte de la que ya uses. La guarda {tool}: Stardust no la lee.
Los agentes trabajan con ella: si no quieres que tengan acceso a tu cuenta, usa una clave de API con límite de gasto.";
        done = "Listo: ya puedes volver a Stardust.";
        failed = "no se ha iniciado sesión";
        logout_failed = "no se ha cerrado la sesión";
    }

    cli_clone {
        usage = "uso: stardust clone REPO [CARPETA] [--name N]";
        unknown_flag = "opción desconocida";
        downloading = "descargando";
        unpacking = "desempaquetando";
        writing = "escribiendo archivos";
        done(project, folder) = "{project} en {folder}";
    }

    cli_list {
        running = "en marcha";
        paused = "en pausa";
        summary(state, running, max, free, total) = "{state} · {running}/{max} nodos · {free} de {total} MB libres";
        delivered(what) = "entregado: {what}";
        needs_you = "Te necesitan:";
        decide = "decidir";
        review = "revisar";
        repair = "reparar";
        diff(files, added, removed) = "{files} fich. +{added} -{removed}";
        usage(tokens, cost) = "{tokens} tokens, {cost:.2} $";
    }

    cli_event {
        spawn = "creado";
        started = "inicio";
        tool = "acción";
        handoff = "relevo";
        gate = "revisión";
        merged = "entregado";
        fault = "fallo";
        retry = "reintento";
        directive = "instrucción";
        cancelled = "cancelado";
        system = "sistema";
    }

    cli_approve {
        not_waiting(node) = "{node} no está esperando aprobación";
        no_commit = "el gate no tiene commit";
        changed = "el gate ha cambiado mientras se leía; repite la orden";
        diff(files, added, removed) = "{files} ficheros, +{added} -{removed}";
        files_missing = "el diff es demasiado grande: faltan ficheros en esta lista y puede haber entre ellos binarios, enlaces o ejecutables; revísalos con git";
        full_diff(command) = "Diff completo: {command}";
        merges(branch) = "Aprobar fusiona en {branch}, en este equipo.";
        opens_pull_request(branch) = "Aprobar sube la rama a GitHub y abre un pull request en borrador contra {branch}, con los resúmenes de los agentes.";
        question = "¿Aprobar?";
        done = "aprobado";
        declined = "no se ha aprobado";
        symlink = "enlace simbólico: comprueba a dónde apunta";
        submodule = "submódulo: su contenido no aparece en el diff";
        new_executable = "fichero ejecutable nuevo";
        mode_change = "cambia los permisos o el tipo del fichero";
        binary = "binario: su contenido no aparece en el diff";
    }

    cli_discard {
        stops(nodes) = "Se detiene lo que está en marcha: {nodes}.";
        deletes(branches) = "Se borran para siempre sus worktrees, sus ramas locales {branches}, sus logs y su ficha.";
        keeps_delivered(what) = "Lo ya entregado no se toca: {what}";
        loses_work = "Su trabajo no se ha entregado: se pierde.";
        question = "¿Descartar?";
        done = "descartado";
        declined = "no se ha descartado";
    }
}
