crate::catalog::catalog! {
    job {
        queued = "Pendiente";
        running = "En marcha";
        checkpoint = "Por revisar";
        completed = "Terminado";
        asks = "Pregunta";
        failed = "Fallido";
        stopped = "Detenido";
        decide = "Decidir";
        review = "Revisar";
        repair = "Reparar";
    }

    phase {
        queued = "Pendiente";
        running = "En marcha";
        checkpoint = "Por revisar";
        verified = "Hecha";
        asks = "Pregunta";
        rejected = "Rechazada";
        failed = "Fallida";
        stopped = "Detenida";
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
        diff(files, added, removed) = match files { 1 => "{files} fichero, +{added} -{removed}", _ => "{files} ficheros, +{added} -{removed}" };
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

    launch {
        closed_early(status, reason) = "stardustd se ha cerrado al arrancar ({status}): {reason}";
        cannot_watch(error) = "no se puede vigilar stardustd: {error}";
        cannot_start(path, error) = "no se puede arrancar {path}: {error}";
        no_terminal = "no se encuentra ninguna terminal: copia la orden y ejecútala en la tuya";
        no_executable(error) = "no se localiza el ejecutable: {error}";
        missing(path) = "no se encuentra {path}";
        no_details = "sin más detalles";
        press_enter = "Pulsa Intro para cerrar. ";
    }

    link {
        too_large = "la petición es demasiado grande";
        offline = "sin conexión con stardustd";
        silent = "stardustd no responde";
        window_closed = "la ventana se ha cerrado";
        not_running = "stardustd no está en marcha";
        bad_socket(error) = "no se puede usar el socket: {error}";
        open_folder(path) = "{path} no es un directorio privado del usuario";
        not_a_socket(path) = "{path} no es un socket del usuario";
        foreign_socket = "el socket lo atiende otro usuario";
        no_greeting = "stardustd no ha saludado al conectar";
        closed = "stardustd ha cerrado la conexión";
        lost(error) = "conexión con stardustd perdida: {error}";
        too_long = "mensaje demasiado largo";
        unexpected_reply = "respuesta inesperada de stardustd";
        dropped = "se perdió la conexión";
    }

    warning {
        binary = "archivo binario, su contenido no se puede revisar aquí";
        symlink = "enlace simbólico";
        submodule = "submódulo: apunta a código de otro repositorio";
        new_executable = "archivo nuevo ejecutable";
        now_executable = "cambian los permisos: ahora es ejecutable";
        permissions = "cambian los permisos";
    }

    answer {
        placeholder = "Tu respuesta…";
        sending = "Enviando…";
        send = "Responder y continuar";
        incomplete = "Falta alguna respuesta.";
    }

    clone {
        source_hint = "dueño/repositorio, o su dirección";
        dest = "Carpeta de destino";
        name_hint = "Si lo dejas vacío, el del repositorio";
        source = "Repositorio";
        note = "Los privados usan tu sesión de git, SSH o gh. Stardust no pide ni guarda contraseñas.";
        start = "Clonar y crear";
        cancelling = "Cancelando…";
        connecting = "Conectando con GitHub…";
        downloading = "Descargando…";
        unpacking = "Desempaquetando…";
        writing = "Escribiendo los archivos…";
        title(name) = "Clonando {name}";
        background = "Puedes seguir con otra cosa: te avisaremos al terminar.";
    }

    folder {
        example = "~/proyectos/mi-repo";
        not_absolute = "escribe la ruta completa, desde / o ~/";
        projects = "~/proyectos";
        choose = "Elegir";
        choose_folder = "Elegir carpeta";
        browse = "Elegir…";
        picker_failed = "No se ha podido abrir el selector de carpetas. Escribe la ruta a mano.";
        missing = "esta carpeta no existe";
        not_a_repository = "no es la raíz de un repositorio git";
    }

    common {
        name = "Nombre";
        cancel = "Cancelar";
        keep = "Conservar";
        close = "Cerrar";
        retry = "Reintentar";
        sessions(n) = match n { 1 => "{n} sesión", _ => "{n} sesiones" };
        files(n) = match n { 1 => "{n} archivo", _ => "{n} archivos" };
    }

    discard {
        sending = "Descartando…";
        remove = "Quitar";
        ask = "Descartar…";
        stops = "Se detendrá y se perderán los cambios no entregados.";
        loses = "Se perderán los cambios no entregados.";
        confirm = "Descartar el job";
    }

    events {
        title = "Eventos";
        shrink = "Reducir";
        grow = "Ampliar";
        none = "Sin eventos todavía.";
    }

    nav {
        new_project = "Nuevo proyecto";
        new_session = "Nueva sesión";
        projects = "Proyectos";
        search_hint = "Buscar un proyecto, una sesión o una acción…";
        settings = "Ajustes";
        resume = "Reanudar";
        needs_you = "Te necesita";
        finished = "Terminados";
        home = "Home";
        work = "Trabajo";
        sessions = "Sesiones";
        search = "Buscar";
        search_label = "Buscar un proyecto, una sesión o una acción";
        pause = "Pausar";
    }

    home {
        title = "¿Qué construimos hoy?";
    }

    job_view {
        your_decision = "Tu decisión";
        will_merge(branch) = "se fusionará en {branch}";
        will_open_pull_request(branch) = "se abrirá un PR en borrador contra {branch}";
        directive_hint = "Qué debe tener en cuenta…";
        answer = "Responder";
        review = "Revisar los cambios";
        choose_phase = "Elegir la fase";
        continue_job = "Continuar";
        retry_phase(phase) = "Reintentar «{phase}»";
        stop_ask = "Detener…";
        stop_loses = "La fase en marcha se perderá.";
        keep_going = "Seguir";
        stop = "Detener el job";
        see_phases = "Ver las fases";
        graph = "Grafo";
        back = "Volver a Trabajo";
        summary = "Resumen";
        activity = "Actividad";
        log = "Log";
        attempt_took(n, time) = "intento {n} · {time}";
        now = "Ahora";
        result = "Resultado";
        agent = "Agente";
        command = "Orden";
        fixes(agent, n) = "Si falla, {agent} lo corrige y se repite, hasta {n} veces.";
        not_started = "Aún no ha empezado.";
        decide_delivery = "Mira los cambios y decide si se entregan.";
        no_summary = "No dejó ningún resumen.";
        needs_answers = "Para seguir, el agente necesita que decidas:";
        why_rejected = "Por qué lo rechazaste";
        what_failed = "Qué ha fallado";
        stopped_by_you = "La detuviste tú";
        stopped_note = "Lo que llevaba este intento no se conserva. Al continuar, la fase empieza de nuevo.";
        fix_note = "Para corregirlo, elige la fase que debe cambiar, dale una instrucción y repítela.";
        tokens = "Tokens";
        cost = "Coste";
        commit = "Commit";
        directives = "Instrucciones para el siguiente intento";
        save_directive = "Guardar instrucción";
        directive_note = "No interrumpe el intento en marcha.";
        no_tools_yet = "El agente aún no ha usado ninguna herramienta.";
        no_tools = "Esta fase no usa herramientas: mira su log.";
        gone = "Este job ya no existe.";
        repeat = "Repetir esta fase";
        repeat_with_next(n) = match n { 1 => "Repetir esta fase y la siguiente", _ => "Repetir esta fase y las {n} siguientes" };
        hidden_steps(n) = "{n} pasos anteriores no se muestran";
        commit_copied = "Commit copiado";
    }

    log {
        failed(error) = "No se pudo leer el log: {error}";
        none = "Esta fase aún no tiene log.";
    }

    palette {
        home = "Ir a Home";
        work = "Ir a Trabajo";
        events = "Mostrar u ocultar los eventos";
        graph = "Ver el grafo del job";
        pause = "Poner en pausa";
        project = "Proyecto";
        session = "Sesión";
        job = "Job";
        none = "Nada coincide.";
        help = "↑ ↓ para moverte · Intro para elegir · Esc para cerrar";
    }

    account {
        checking = "Comprobando…";
        ready_with_key = "Lista, con clave de API";
        ready = "Lista";
        signed_out = "Sin iniciar sesión";
        login = "Iniciar sesión";
        logout = "Cerrar sesión";
    }

    service {
        connecting = "Conectando…";
        outdated = "Es de una versión anterior a la app. Al reiniciarlo se detienen los agentes que estén trabajando";
        offline_because(reason) = "Sin conexión: {reason}";
        name = "Servicio";
        stop_and_restart = "Detener y reiniciar";
        restart = "Reiniciar servicio";
        outdated_banner = "La app se ha actualizado, pero el servicio sigue siendo el anterior. Al reiniciarlo se detienen los agentes que estén trabajando; las conversaciones se conservan.";
        connecting_banner = "Conectando con stardustd…";
        offline_banner(reason) = "Sin conexión: {reason}. Reintentando; lo que ves puede estar anticuado.";
        paused = "En pausa";
        online = "Conectado";
        connecting_short = "Conectando";
        needs_restart = "Falta reiniciar";
        offline = "Sin conexión";
        memory(free, total) = "RAM libre {free} de {total}";
        working(n) = "Agentes trabajando: {n}";
        idle = "En marcha, sin agentes trabajando";
        busy(n) = match n { 1 => "En marcha, con {n} agente trabajando", _ => "En marcha, con {n} agentes trabajando" };
    }

    settings {
        accounts = "Cuentas de los agentes";
        accounts_note = "Se abre en una terminal el programa oficial de cada agente, que guarda la sesión: Stardust no la lee. Para usar una clave de API, ejecuta stardust login claude --api-key (o codex, o agy).";
        service = "Servicio en segundo plano";
        service_note = "Mantiene las sesiones y los agentes en marcha aunque cierres la ventana. Al reiniciarlo, las conversaciones se conservan.";
        language = "Idioma";
        language_note = "Automático usa el idioma del sistema. Los agentes reciben sus instrucciones en español y responden en el idioma en que les escribas.";
        automatic = "Automático";
        not_saved(error) = "No se han podido guardar los ajustes: {error}";
    }

    changes {
        title = "Cambios";
        too_many = "Son demasiados para verlos enteros: aquí no se pueden entregar.";
        choose_phase = "Elige una fase para ver sus cambios.";
        delivered = "Todo lo que se entregó";
        to_deliver = "Todo lo que se entregaría";
        of_phase = "Lo que ha cambiado esta fase";
        none_yet = "Esta fase aún no ha entregado cambios.";
        loading = "Cargando los cambios…";
        failed(error) = "No se han podido leer los cambios: {error}";
        outdated = "El trabajo ha cambiado: lo que viste ya no vale para aprobar.";
        load_current = "Cargar los cambios actuales";
        none = "Sin cambios respecto a la base.";
        missing = "… aquí faltan cambios …";
    }

    project {
        folder = "Carpeta del repositorio";
        name_hint = "Si lo dejas vacío, el de la carpeta";
        from_folder = "Carpeta de este equipo";
        from_github = "Clonar de GitHub";
        name = "Nombre del proyecto";
        setup_hint = "Por ejemplo, pnpm install";
        check_hint = "Por ejemplo, pnpm check";
        model_hint = "Modelo: vacío para el predeterminado";
        needs_name = "El proyecto necesita un nombre";
        bad_defaults = "El modelo o alguna de las órdenes no son válidos";
        last_used = "El último usado";
        agent = "Agente por defecto";
        setup = "Preparación";
        setup_note = "Orden que deja listo el worktree de un job antes de empezar.";
        check = "Comprobación";
        check_note = "Orden que debe pasar un job para poder entregarse.";
        save = "Guardar";
        creating = "Creando…";
        create = "Crear proyecto";
        preferences = "Preferencias";
        remove = "Quitar";
        no_sessions = "Este proyecto aún no tiene sesiones abiertas.";
        worktrees = "Worktrees";
        archived(n) = "Archivadas · {n}";
    }

    worktree {
        new_session = "Nueva sesión aquí";
        retire = "Retirar";
        discard = "Descartar los cambios";
        discard_warning(branch) = "Se borrarán la carpeta y la rama {branch}, con lo que no hayas entregado.";
        discard_confirm = "Descartar";
        pending = "Sin crear";
        unsaved = "Sin guardar";
        free = "Libre";
        busy = "En uso";
        saving = "Guardando";
        delivering = "Entregando";
        retiring = "Retirando";
        retired = "Retirado";
    }

    session {
        placeholder = "Escribe un mensaje…";
        more = "Más opciones";
        same_worktree = "Nueva sesión en este worktree";
        unarchive = "Recuperar del archivo";
        archive = "Archivar la sesión";
        retire = "Retirar el worktree y conservar la rama";
        discard = "Descartar los cambios…";
        delete = "Borrar la conversación…";
        delete_keeps(branch) = "Se borrará la conversación. Los cambios siguen en la rama {branch}.";
        delete_confirm = "Borrar";
        delete_warning = "Se borrará la conversación.";
        pull_request_merged = "Pull request fusionado";
        see_pull_request = "Ver el pull request";
        merge(branch) = "Fusionar en {branch}";
        open_pull_request = "Abrir pull request";
        stop = "Parar";
        send = "Enviar";
        reading = "Leyendo la sesión…";
        archived = "Archivada";
        working = "Trabajando";
        your_turn = "Te toca";
        stopped = "Parada";
        shared(n) = match n { 1 => "Lo comparte otra sesión", _ => "Lo comparten otras {n} sesiones" };
        branch_copied = "Rama copiada";
        path_copied = "Ruta del worktree copiada";
    }

    turn {
        stopped = "Parado";
        failed = "Ha fallado";
        limit = "Sin uso disponible";
        done = "Terminado";
    }

    tool {
        read = "Lee";
        edit = "Edita";
        write = "Escribe";
        run = "Ejecuta";
        search = "Busca";
        fetch = "Consulta";
    }

    start {
        other_folder = "Otra carpeta: ~/proyectos/mi-repo";
        placeholder = "¿Qué quieres hacer?";
        model_name = "Nombre del modelo";
        default_model = "Predeterminado";
        copy = "Copiar";
        no_project = "Sin proyecto, en una carpeta";
        from_branch = "Partir de la rama";
        in_worktree = "O seguir en un worktree";
        branch_note = "El agente trabaja en su propio worktree. La rama y los tuyos no cambian hasta que fusionas.";
        not_ready(tool) = "{tool} aún no está listo";
        check_again = "Comprobar de nuevo";
        reading_models = "Buscando sus modelos…";
        models_failed(error) = "No se han podido leer sus modelos: {error}";
        show_less = "Mostrar menos";
        show_more = "Mostrar más";
        other_model = "Otro…";
        use_model = "Usar este modelo";
        choose_project = "Elige un proyecto";
        branch = "Rama";
        opening = "Abriendo…";
        start = "Empezar";
        repository(error) = "Repositorio: {error}";
        bad_model = "Modelo: el nombre no es válido";
        not_remembered(error) = "No se ha podido recordar el repositorio: {error}";
        order_copied = "Orden copiada";
    }

    work {
        needs_decision(phase) = "«{phase}» no puede seguir sin que decidas.";
        see_context = "Ver el contexto";
        ready(files, delivery) = "Listo, con {files}. Si lo apruebas, {delivery}.";
        waits_approval(phase, files) = "«{phase}» espera tu visto bueno, con {files}.";
        rejected = "Lo rechazaste. Elige qué fase debe repetirse y con qué instrucción.";
        stopped(phase) = "Lo detuviste en «{phase}». Al continuar, esa fase empieza de nuevo.";
        see_detail = "Ver el detalle";
        failed(phase) = "«{phase}» ha fallado.";
        failed_attempt(phase, n) = "«{phase}» ha fallado en el intento {n}.";
        queued = "espera su turno";
        phases_done(done, total) = "{done} de {total} fases hechas";
        archived = "Archivadas";
        offline_note = "Puede que algo te necesite y no se vea hasta que vuelva la conexión.";
        nothing_but_paused = "Nada te necesita, pero todo está en pausa";
        paused_note = "No empezará ninguna fase hasta que lo reanudes en la barra superior.";
        nothing = "Nada te necesita";
        nothing_note = "Aquí aparecerá lo que tengas que decidir, revisar o reparar.";
        first_title = "Empieza tu primera sesión";
        first_note = "Una sesión es una conversación con un agente sobre un repositorio. Trabaja en una copia aislada: tu rama no cambia hasta que lo apruebas.";
        say = "Di qué quieres";
        say_note = "Con tus palabras, y corrige sobre la marcha.";
        watch = "El agente trabaja a la vista";
        watch_note = "Ves lo que lee, edita y ejecuta, y puedes pararlo cuando quieras.";
        decide = "Tú decides";
        decide_note = "Ves todos los cambios antes de fusionarlos o de abrir un PR en borrador.";
        start = "Empezar una sesión";
        pull_request_open(n, branch) = "PR #{n} abierto contra {branch}";
        open_github = "Abrir en GitHub";
        merged(branch, commit) = "Fusionado en {branch} · {commit}";
        hidden(n) = "Y {n} más: búscalos con Ctrl K.";
        changed_files(n) = match n { 1 => "{n} archivo cambiado", _ => "{n} archivos cambiados" };
        pull_request(n) = "PR #{n}";
    }

    review {
        reason_hint = "Qué hay que corregir…";
        will_merge(branch, repo) = "Se fusionará en la rama «{branch}» de {repo}.";
        will_open_pull_request(branch) = "Se subirá una rama a GitHub y se abrirá un PR en borrador contra «{branch}».";
        will_continue = "El job continuará con la fase siguiente; todavía no se entrega nada.";
        needs_diff = "Hay que cargar los cambios de este commit para poder aprobarlo.";
        offline = "Sin conexión: no se puede aprobar.";
        sent = "Aprobación enviada; esperando a stardustd…";
        approving = "Aprobando…";
        approve_merge(branch) = "Aprobar y fusionar en {branch}";
        approve_pull_request = "Aprobar y abrir PR en borrador";
        approve = "Aprobar y continuar";
        commit = "Vas a aprobar el commit";
        reject_ask = "Rechazar…";
        back = "Volver";
        reject = "Rechazar";
        warnings = "⚠ Hay cambios que no se ven leyendo las líneas:";
        more_warnings(n) = "…y {n} más, marcados en la lista.";
        truncated = "Los cambios no caben enteros: aquí no se ve todo lo que se aprobaría. Revisa el commit completo con git.";
        accept = "Lo he revisado completo";
        accepted = "Lo he revisado completo: marcado";
        not_accepted = "Lo he revisado completo: sin marcar";
    }

    graph {
        not_started = "sin iniciar";
        attempt(n) = "intento {n}";
        choose_job = "Elige un job para ver su grafo.";
        reset = "Restablecer";
        help = "Doble clic en una fase para abrirla";
    }

    event {
        spawn = "Creado";
        started = "Inicio";
        tool = "Acción";
        handoff = "Relevo";
        gate = "Revisión";
        merged = "Entregado";
        fault = "Fallo";
        retry = "Reintento";
        directive = "Instrucción";
        cancelled = "Detenido";
        system = "Sistema";
    }

    step {
        context = "Contexto";
        preflight = "Preflight";
        implement = "Implementar";
        gate = "Gate";
        review = "Revisión";
        fixes = "Ajustes";
        final_gate = "Gate final";
        approval = "Aprobación";
    }

    time {
        now = "ahora mismo";
        minutes(n) = "hace {n} min";
        hours(n) = "hace {n} h";
        days(n) = match n { 1 => "hace {n} día", _ => "hace {n} días" };
    }

    toast {
        dropped_while_sending = "Se cortó la conexión al enviar. Conservo tu mensaje en la caja y, al volver, compruebo si llegó.";
        approved = "Aprobado";
        not_approved(error) = "No se ha aprobado: {error}";
        answered = "Respuesta enviada: la fase vuelve a la cola";
        not_answered(error) = "No se ha enviado la respuesta: {error}";
        discarded = "Job descartado";
        not_discarded(error) = "No se ha descartado: {error}";
        unknown_agents(error) = "No se sabe qué agentes están listos: {error}";
        not_sent(error) = "No se ha enviado: {error}";
        unreadable_changes(error) = "No se pueden leer los cambios: {error}";
        reading_branches = "Buscando las ramas…";
        project_saved = "Proyecto guardado";
        project_removed_keeping_sessions = "Proyecto quitado. Sus sesiones siguen, sin proyecto";
        project_removed = "Proyecto quitado. Su carpeta no se ha tocado";
        merged = "Cambios fusionados";
        pull_request_open = "Pull request abierto";
        session_archived = "Sesión archivada";
        session_restored = "Sesión recuperada";
        conversation_deleted = "Conversación borrada";
        retired_keeping_branch = "Worktree retirado. Sus cambios siguen en la rama";
        retired = "Worktree retirado";
        changes_discarded = "Cambios descartados";
        rejected = "Trabajo rechazado";
        requeued = "La fase vuelve a la cola";
        job_stopped = "Job detenido";
        directive_saved = "Instrucción guardada para el siguiente intento";
        running = "En marcha";
        paused = "En pausa: lo que está en marcha termina, pero no empieza nada nuevo";
        cloned(project) = "Repositorio clonado: ya tienes el proyecto «{project}»";
        clone_cancelled = "Clonación cancelada";
        not_cloned(error) = "No se ha clonado el repositorio: {error}";
        clone_dropped = "se perdió la conexión mientras se clonaba\nSi stardustd sigue en marcha, terminará solo y el proyecto aparecerá en la lista.";
    }

    app {
        no_runtime_dir = "falta XDG_RUNTIME_DIR";
        relative_runtime_dir = "XDG_RUNTIME_DIR debe ser una ruta absoluta";
        no_window = "no se puede abrir la ventana";
    }
}
