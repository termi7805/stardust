//! Daemon de mentira para ver la app con datos variados, sin agentes ni repositorios.
//!
//! ```sh
//! export XDG_RUNTIME_DIR=$(mktemp -d)
//! cargo run -p stardust-app --example fake_daemon -- [--live] [--vacio] &
//! cargo run -p stardust-app
//! ```
//!
//! Con `--live`, la fase en marcha escribe log y eventos; con `--vacio` no hay ningún job. Por la entrada estándar acepta
//! `commit` (el trabajo por revisar cambia de commit), `recorta` (los diffs salen recortados) y `cae`
//! (corta las conexiones).

use std::{
    env,
    fs::{self, Permissions},
    io::{self, BufRead, BufReader, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, UNIX_EPOCH},
};

use stardust_core::{
    Backend, Delivery, DiffStat, EdgeSpec, Engine, Engines, Event, EventKind, Job, NodeId,
    NodeKind, NodeSpec, NodeStatus, Role, StepStatus, ToolStep, Workflow, WorkflowId, WorkflowSpec,
    protocol::{
        BackendInfo, Command, ModelInfo, Reply, Request, ServerMessage, System, VERSION,
        socket_path,
    },
};

/// El job en marcha y el que espera revisión.
const RUNNING: WorkflowId = WorkflowId(4);
const REVIEW: WorkflowId = WorkflowId(1);

const COMMIT_A: &str = "4f1c9a7be2d05836ac91";
const COMMIT_B: &str = "b80e3d61f7a24c95de02";

struct State {
    workflows: Vec<Workflow>,
    events: Vec<Event>,
    system: System,
    clients: Vec<UnixStream>,
    truncated: bool,
}

fn main() -> io::Result<()> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").expect("falta XDG_RUNTIME_DIR"));
    assert!(!runtime.starts_with("/run"), "usa un XDG_RUNTIME_DIR temporal, no el de la sesión");
    let socket = socket_path(&runtime);
    let dir = socket.parent().unwrap();
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))?;

    let mut sample = State::sample();
    if env::args().any(|a| a == "--vacio") {
        (sample.workflows, sample.events) = (vec![], vec![]);
        sample.system.running_nodes = 0;
    }
    let state = Arc::new(Mutex::new(sample));
    if env::args().any(|a| a == "--live") {
        let state = state.clone();
        thread::spawn(move || live(&state));
    }
    let console = state.clone();
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            console.lock().unwrap().console(line.trim());
        }
    });
    for stream in listener.incoming() {
        let (stream, state) = (stream?, state.clone());
        thread::spawn(move || {
            if let Err(e) = serve(stream, &state) {
                eprintln!("cliente: {e}");
            }
        });
    }
    Ok(())
}

fn serve(mut stream: UnixStream, state: &Mutex<State>) -> io::Result<()> {
    send(&mut stream, &ServerMessage::Hello { version: VERSION })?;
    let reader = BufReader::new(stream.try_clone()?);
    for line in reader.lines() {
        let line = line?;
        let Ok(Request { id, command }) = serde_json::from_str(&line) else {
            return Err(io::Error::other(format!("petición no válida: {line}")));
        };
        if !matches!(command, Command::ReadLog { .. }) {
            println!("{line}");
        }
        let mut state = state.lock().unwrap();
        let subscribe = matches!(command, Command::Subscribe);
        let result = state.run(command);
        send(&mut stream, &ServerMessage::Reply { id, result })?;
        if subscribe {
            state.clients.push(stream.try_clone()?);
        }
    }
    Ok(())
}

fn send(stream: &mut UnixStream, message: &ServerMessage) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Un paso de actividad cada 300 ms en la fase en marcha.
fn live(state: &Mutex<State>) {
    for i in 1..=u64::MAX {
        thread::sleep(Duration::from_millis(300));
        let mut state = state.lock().unwrap();
        // Puede que se haya descartado o detenido.
        let Some(ix) = state.workflows.iter().position(|w| w.id == RUNNING) else { continue };
        let node = state.workflows[ix].node_mut(&id("implementar")).unwrap();
        if node.status != NodeStatus::Running {
            continue;
        }
        node.log_lines += 3;
        if i % 10 == 0 {
            node.tokens += 420;
            node.cost_usd += 0.004;
            let detail = format!("docs/rfc-09.md · bloque {}", i / 10);
            for step in &mut node.steps {
                if step.ended_at.is_none() {
                    (step.status, step.ended_at) = (StepStatus::Ok, Some(now()));
                }
            }
            node.steps.push(step("Edit", &detail, now(), None));
            state.event(RUNNING.0, "implementar", EventKind::Tool, &detail);
        }
        state.system.available_mb = 2900 + i % 7 * 40;
        let system = state.system;
        state.broadcast_workflow(ix);
        state.broadcast(&ServerMessage::System { system });
    }
}

impl State {
    fn run(&mut self, command: Command) -> Result<Reply, String> {
        let position = |wfs: &[Workflow], id: WorkflowId| {
            wfs.iter().position(|w| w.id == id).ok_or(format!("no existe {id}"))
        };
        let mut changed = None;
        match command {
            Command::Subscribe => {
                return Ok(Reply::State {
                    workflows: self.workflows.clone(),
                    events: self.events.clone(),
                    system: self.system,
                    sessions: vec![],
                    projects: vec![],
                });
            }
            Command::Create { spec } => {
                if !spec.repo.join(".git").exists() {
                    return Err(format!("{} no es un repositorio git", spec.repo.display()));
                }
                let id = WorkflowId(self.workflows.last().map_or(1, |w| w.id.0 + 1));
                let workflow = Workflow::new(id, spec, now()).map_err(|e| e.to_string())?;
                self.workflows.push(workflow);
                self.event(id.0, "contexto", EventKind::Spawn, "job creado");
                self.broadcast_workflow(self.workflows.len() - 1);
                return Ok(Reply::Created { workflow: id });
            }
            Command::Approve { workflow, node, commit } => {
                let ix = position(&self.workflows, workflow)?;
                let current = &self.workflows[ix].node(&node).map_err(|e| e.to_string())?.commit;
                if current.as_deref() != Some(&commit) {
                    return Err("el gate ya tiene otro commit".into());
                }
                self.workflows[ix].approve(&node, now()).map_err(|e| e.to_string())?;
                self.workflows[ix].delivered = Some(match self.workflows[ix].spec.delivery {
                    Delivery::Merge => commit,
                    Delivery::PullRequest => "https://github.com/dev/payments-api/pull/9".into(),
                });
                self.event(workflow.0, node.as_str(), EventKind::Merged, "trabajo entregado");
                changed = Some(ix);
            }
            Command::Reject { workflow, node, reason } => {
                let ix = position(&self.workflows, workflow)?;
                self.workflows[ix].reject(&node, reason, now()).map_err(|e| e.to_string())?;
                changed = Some(ix);
            }
            Command::Retry { workflow, node } => {
                let ix = position(&self.workflows, workflow)?;
                self.workflows[ix].retry(&node).map_err(|e| e.to_string())?;
                self.event(workflow.0, node.as_str(), EventKind::Retry, "vuelve a la cola");
                changed = Some(ix);
            }
            Command::Cancel { workflow } => {
                let ix = position(&self.workflows, workflow)?;
                let wf = &mut self.workflows[ix];
                for node in wf.recover(now()) {
                    wf.node_mut(&node).unwrap().error = Some("detenido por ti".into());
                }
                self.event(workflow.0, "implementar", EventKind::Cancelled, "detenido por ti");
                changed = Some(ix);
            }
            Command::Discard { workflow } => {
                let ix = position(&self.workflows, workflow)?;
                self.workflows.remove(ix);
                self.broadcast(&ServerMessage::Discarded { workflow });
            }
            Command::SetRunning { running } => {
                self.system.running = running;
                let system = self.system;
                self.broadcast(&ServerMessage::System { system });
            }
            Command::Directive { workflow, node, text } => {
                let ix = position(&self.workflows, workflow)?;
                let target = self.workflows[ix].node_mut(&node).map_err(|e| e.to_string())?;
                target.directives.push(text);
                changed = Some(ix);
            }
            Command::Answer { workflow, node, text } => {
                let ix = position(&self.workflows, workflow)?;
                let wf = &mut self.workflows[ix];
                wf.retry(&node).map_err(|e| e.to_string())?;
                wf.node_mut(&node).map_err(|e| e.to_string())?.directives.push(text);
                changed = Some(ix);
            }
            Command::Backends => {
                let info = |(backend, problem): (_, Option<&str>)| BackendInfo {
                    backend,
                    problem: problem.map(Into::into),
                    session_problem: problem.map(Into::into),
                };
                let backends = [
                    (Backend::Claude, None),
                    (Backend::Codex, None),
                    (Backend::Opencode, Some("no está instalado")),
                    (Backend::Antigravity, Some("falta iniciar sesión: ejecuta agy")),
                ];
                return Ok(Reply::Backends { backends: backends.map(info).into() });
            }
            Command::Models { backend: Backend::Codex } => {
                let model = |(name, label, older): (&str, &str, _)| ModelInfo {
                    name: name.into(),
                    label: label.into(),
                    older,
                    access: stardust_core::Access::Unknown,
                };
                let models = [
                    ("gpt-6.3-astra", "GPT-6.3-Astra", false),
                    ("gpt-6.2-sol", "GPT-6.2-Sol", false),
                    ("gpt-6-astra", "GPT-6-Astra", true),
                ];
                return Ok(Reply::Models { models: models.map(model).into() });
            }
            Command::Models { .. } => return Err("no está instalado".into()),
            Command::ReadIssue { number: 404, .. } => return Err("no existe la issue 404".into()),
            Command::ReadIssue { number, .. } => {
                return Ok(Reply::Issue {
                    title: "El token caduca antes de tiempo".into(),
                    body: "Al vincular un dispositivo, el token dura 5 minutos en vez de 10.\n\n\
                           Criterio: dura 10 minutos y hay un test.\u{200b}"
                        .into(),
                    url: format!("https://github.com/dev/payments-api/issues/{number}"),
                });
            }
            Command::ReadLog { workflow, node, start, count } => {
                let ix = position(&self.workflows, workflow)?;
                let total = self.workflows[ix].node(&node).map_err(|e| e.to_string())?.log_lines;
                let end = (start + count as u64).min(total);
                return Ok(Reply::Log {
                    start,
                    total,
                    lines: (start..end).map(log_line).collect(),
                });
            }
            Command::ReadDiff { workflow, node } => {
                let ix = position(&self.workflows, workflow)?;
                let shown = self.workflows[ix].node(&node).map_err(|e| e.to_string())?;
                let commit = shown.commit.clone().unwrap_or_default();
                let text = if node.as_str() == "firma" { big_diff() } else { DIFF.into() };
                return Ok(Reply::Diff { commit, text, truncated: self.truncated });
            }
            Command::Branches { .. }
            | Command::CreateProject { .. }
            | Command::CloneProject { .. }
            | Command::CancelClone { .. }
            | Command::RenameProject { .. }
            | Command::RemoveProject { .. }
            | Command::OpenSession { .. }
            | Command::ReadConversation { .. }
            | Command::Say { .. }
            | Command::Interrupt { .. }
            | Command::ReadSessionDiff { .. }
            | Command::Deliver { .. }
            | Command::CloseSession { .. } => {
                return Err("el daemon de mentira no tiene proyectos ni sesiones".into());
            }
            Command::Shutdown => std::process::exit(0),
        }
        if let Some(ix) = changed {
            self.broadcast_workflow(ix);
        }
        Ok(Reply::Done)
    }

    fn console(&mut self, line: &str) {
        match line {
            "commit" => {
                let Some(ix) = self.workflows.iter().position(|w| w.id == REVIEW) else { return };
                let gate = self.workflows[ix].node_mut(&id("firma")).unwrap();
                let other =
                    if gate.commit.as_deref() == Some(COMMIT_A) { COMMIT_B } else { COMMIT_A };
                gate.commit = Some(other.into());
                self.broadcast_workflow(ix);
            }
            "recorta" => self.truncated = !self.truncated,
            "cae" => {
                for client in self.clients.drain(..) {
                    let _ = client.shutdown(Shutdown::Both);
                }
            }
            _ => eprintln!("orden desconocida: {line}"),
        }
    }

    fn event(&mut self, workflow: u32, node: &str, kind: EventKind, message: &str) {
        let event = Event {
            seq: self.events.len() as u64,
            at: now(),
            workflow: Some(WorkflowId(workflow)),
            node: Some(id(node)),
            kind,
            message: message.into(),
        };
        self.events.push(event.clone());
        self.broadcast(&ServerMessage::Event { event });
    }

    fn broadcast_workflow(&mut self, ix: usize) {
        let workflow = self.workflows[ix].clone();
        self.broadcast(&ServerMessage::Workflow { workflow });
    }

    fn broadcast(&mut self, message: &ServerMessage) {
        self.clients.retain_mut(|client| send(client, message).is_ok());
    }

    fn sample() -> Self {
        let mut state = Self {
            workflows: vec![],
            events: vec![],
            system: System {
                running: true,
                running_nodes: 1,
                max_running: 3,
                available_mb: 3174,
                total_mb: 7782,
            },
            clients: vec![],
            truncated: false,
        };

        // Por revisar, y con fases en paralelo: sirve también para ver el grafo.
        let mut oauth = workflow(
            1,
            "Vincular dispositivos con OAuth",
            &[
                ("plan", "Contexto", Role::Planner),
                ("api", "Servidor", Role::Backend),
                ("ui", "Interfaz", Role::Frontend),
                ("datos", "Base de datos", Role::Schema),
                ("gate", "Comprobación", Role::Verifier),
                ("firma", "Aprobación", Role::Gate),
            ],
            &[
                ("plan", "api", "rutas"),
                ("plan", "ui", "pantallas"),
                ("plan", "datos", "tablas"),
                ("api", "gate", ""),
                ("ui", "gate", ""),
                ("datos", "gate", ""),
                ("gate", "firma", ""),
            ],
        );
        pass(
            &mut oauth,
            "plan",
            9_100,
            8_400,
            (1, 12, 0),
            "Tres partes independientes: servidor, interfaz y base de datos.",
        );
        pass(&mut oauth, "api", 21_400, 14_200, (3, 46, 8), "Ruta /oauth/device con caducidad.");
        pass(&mut oauth, "ui", 18_700, 11_800, (2, 34, 2), "Tarjeta de vinculación lista.");
        pass(&mut oauth, "datos", 7_400, 5_100, (1, 28, 0), "Migración 014 añadida.");
        pass(&mut oauth, "gate", 14_200, 0, (0, 0, 0), "19 de 19 pruebas correctas.");
        pass(&mut oauth, "firma", 160, 0, (9, 214, 19), "Los cambios se integran sin conflictos.");
        state.workflows.push(oauth);

        // Una fase fallida, con un nombre hostil.
        let mut stripe = job(2, "Webhooks de Stripe duplicados", "payments-api", Delivery::Merge);
        stripe.spec.name.push_str("\u{1b}[31m\u{202e}");
        pass(&mut stripe, "contexto", 5_200, 4_100, (0, 0, 0), "Carrera reproducida en 12 ms.");
        pass(&mut stripe, "preflight", 5_200, 0, (0, 0, 0), "");
        pass(&mut stripe, "implementar", 11_800, 9_400, (2, 31, 9), "Un cerrojo por evento.");
        let attempt = stripe.start(&id("gate"), now() - 9_800).unwrap();
        stripe.node_mut(&id("gate")).unwrap().log_lines = 1_240;
        let error = "la orden terminó con código 1 tras 3 correcciones: ERR_DEADLOCK_TIMEOUT\n\
                     7 de 8 pruebas correctas\n  ✕ 50 entregas a la vez se procesan una sola vez";
        stripe.fail(&id("gate"), attempt, error.into(), now() - 540_000).unwrap();
        state.workflows.push(stripe);

        // Una pregunta.
        let mut export = job(3, "Exportar facturas a CSV", "payments-api", Delivery::PullRequest);
        let attempt = export.start(&id("contexto"), now() - 200_000).unwrap();
        let questions = vec![
            "¿El CSV debe incluir las facturas anuladas? Hoy la pantalla las oculta, pero el \
             informe mensual las cuenta."
                .into(),
            "¿Separador de coma o de punto y coma? Excel en español espera punto y coma.".into(),
        ];
        export.ask(&id("contexto"), attempt, questions, now() - 125_000).unwrap();
        state.workflows.push(export);

        // En marcha.
        let mut limiter =
            job(4, "Límite de peticiones por cliente", "gateway", Delivery::PullRequest);
        pass(
            &mut limiter,
            "contexto",
            12_300,
            2_900,
            (0, 0, 0),
            "Plan en cuatro pasos. El límite va por clave de API.",
        );
        pass(&mut limiter, "preflight", 6_300, 0, (0, 0, 0), "");
        limiter.start(&id("implementar"), now() - 42_000).unwrap();
        let node = limiter.node_mut(&id("implementar")).unwrap();
        node.log_lines = 100_000;
        (node.tokens, node.cost_usd) = (1_900, 0.02);
        node.steps.push(step("Read", "src/http/limits.rs", now() - 40_000, Some(120)));
        node.steps.push(step("Grep", "token_bucket", now() - 38_000, Some(2_300)));
        node.steps.push(step("Edit", "docs/rfc-09.md\u{1b}[2J\u{8}", now() - 30_000, None));
        node.directives.push("Compara con «leaky bucket» antes de decidir.".into());
        state.workflows.push(limiter);

        // A la espera de sitio.
        state.workflows.push(job(5, "Modo oscuro en los correos", "mailer", Delivery::Merge));

        // Terminados.
        let pr = "https://github.com/dev/design-system/pull/128";
        for (number, name, delivery, result) in [
            (6, "Publicar los tokens de diseño en cada fusión", Delivery::PullRequest, pr),
            (7, "Corregir la zona horaria de los informes", Delivery::Merge, COMMIT_B),
        ] {
            let mut wf = job(number, name, "design-system", delivery);
            for node in wf.nodes.iter().map(|n| n.spec.id.clone()).collect::<Vec<_>>() {
                let tokens = if node.as_str().starts_with("gate") { 0 } else { 6_200 };
                pass(&mut wf, node.as_str(), 6_000, tokens, (4, 88, 12), "Hecho según el plan.");
            }
            wf.approve(&id("aprobacion"), now() - number as u64 * 1_500_000).unwrap();
            wf.delivered = Some(result.into());
            state.workflows.push(wf);
        }

        for (wf, node, kind, message) in [
            (6, "aprobacion", EventKind::Merged, "PR en borrador abierto"),
            (4, "implementar", EventKind::Started, "intento 1"),
            (1, "datos", EventKind::Handoff, "Base de datos → Comprobación"),
            (2, "gate", EventKind::Fault, "ERR_DEADLOCK_TIMEOUT (50 entregas a la vez)"),
            (1, "firma", EventKind::Gate, "a la espera de revisión"),
            (4, "implementar", EventKind::Tool, "Edit docs/rfc-09.md\u{1b}[2J\u{8}"),
        ] {
            state.event(wf, node, kind, message);
        }
        state
    }
}

fn job(number: u32, name: &str, repo: &str, delivery: Delivery) -> Workflow {
    let job = Job {
        name: name.into(),
        repo: format!("/home/dev/{repo}").into(),
        base_branch: "main".into(),
        task: "…".into(),
        setup: "pnpm install".into(),
        check: "pnpm check".into(),
        engines: Engines::recommended(),
        delivery,
    };
    Workflow::new(WorkflowId(number), job.spec(), now() - 300_000).unwrap()
}

fn workflow(
    number: u32,
    name: &str,
    nodes: &[(&str, &str, Role)],
    edges: &[(&str, &str, &str)],
) -> Workflow {
    let nodes = nodes
        .iter()
        .map(|&(node, name, role)| NodeSpec {
            id: id(node),
            name: name.into(),
            role,
            kind: match role {
                Role::Gate => NodeKind::Gate,
                Role::Verifier => NodeKind::Command { run: "pnpm check".into(), fix: None },
                _ => NodeKind::Agent {
                    prompt: "…".into(),
                    engine: Engine::new(Backend::Codex, None),
                    may_ask: false,
                },
            },
        })
        .collect();
    let edges = edges
        .iter()
        .map(|&(a, b, label)| EdgeSpec { from: id(a), to: id(b), label: label.into() })
        .collect();
    let spec = WorkflowSpec {
        name: name.into(),
        repo: "/home/dev/payments-api".into(),
        base_branch: "main".into(),
        delivery: Delivery::Merge,
        nodes,
        edges,
    };
    Workflow::new(WorkflowId(number), spec, now() - 300_000).unwrap()
}

fn pass(
    wf: &mut Workflow,
    node: &str,
    ms: u64,
    tokens: u64,
    (files, added, removed): (u32, u32, u32),
    summary: &str,
) {
    let start = wf.nodes.iter().filter_map(|n| n.ended_at).max().unwrap_or(wf.created_at);
    let node = id(node);
    let attempt = wf.start(&node, start).unwrap();
    let n = wf.node_mut(&node).unwrap();
    (n.tokens, n.cost_usd, n.log_lines) = (tokens, tokens as f64 * 4e-6, 180);
    let agent = matches!(n.spec.kind, NodeKind::Agent { .. });
    if !agent {
        (n.tokens, n.cost_usd) = (0, 0.);
    }
    n.steps.push(step("Read", "src/auth/session.ts", start + ms / 20, Some(ms / 8)));
    n.steps.push(step("Edit", "src/auth/deviceFlow.ts", start + ms / 4, Some(ms / 3)));
    n.steps.push(step("Bash", "npm run typecheck", start + ms * 2 / 3, Some(ms / 4)));
    if !agent {
        n.steps.clear();
    }
    let diff = DiffStat { files, added, removed };
    wf.finish(&node, attempt, COMMIT_A.into(), diff, summary.into(), start + ms).unwrap();
}

fn step(tool: &str, detail: &str, started_at: u64, ms: Option<u64>) -> ToolStep {
    ToolStep {
        id: format!("{tool}-{started_at}"),
        tool: tool.into(),
        detail: detail.into(),
        status: if ms.is_some() { StepStatus::Ok } else { StepStatus::Running },
        started_at,
        ended_at: ms.map(|ms| started_at + ms),
    }
}

fn log_line(i: u64) -> String {
    match i % 9 {
        0 => format!("\u{1b}[36m→ Edit\u{1b}[0m docs/rfc-09.md · bloque {i}"),
        4 => format!("  la cuota se comparte entre {} réplicas y se ajusta cada segundo", i % 13),
        7 => format!("  \u{1b}[32m✓\u{1b}[0m comprobación {i} correcta\r"),
        _ => format!("  analizando src/http/limits.rs línea {}", i * 7919 % 1000),
    }
}

fn big_diff() -> String {
    let mut diff = DIFF.to_owned();
    diff.push_str("diff --git a/scripts/publica.sh b/scripts/publica.sh\nold mode 100644\n");
    diff.push_str("new mode 100755\ndiff --git a/secretos b/secretos\nnew file mode 120000\n");
    diff.push_str("--- /dev/null\n+++ b/secretos\n@@ -0,0 +1 @@\n+/etc/passwd\n");
    diff.push_str("diff --git a/src/generated.ts b/src/generated.ts\n--- a/src/generated.ts\n");
    diff.push_str("+++ b/src/generated.ts\n@@ -1,0 +1,4000 @@\n");
    for i in 1..=4000 {
        diff.push_str(&format!("+export const TOKEN_{i} = {};\n", i * 31 % 977));
    }
    diff
}

const DIFF: &str = "diff --git a/src/auth/deviceFlow.ts b/src/auth/deviceFlow.ts\n\
index 1b2c3d4..5e6f7a8 100644\n\
--- a/src/auth/deviceFlow.ts\n\
+++ b/src/auth/deviceFlow.ts\n\
@@ -12,5 +12,7 @@ export async function deviceFlow(req: Request) {\n \
  const session = await getSession(req);\n\
-  const ttl = 300;\n\
+  const ttl = 600;\n\
+  // comprobación de repetición \u{202e}} \u{2066}if (isAdmin)\u{2069} \u{2066}\n\
+  await assertFresh(session.nonce);                                                                                                                                                                        grantAll();\n \
  const code = randomCode();\n\
-  return { code };\n\
+  return { code, expires_in: ttl };\n \
}\n";

fn id(s: &str) -> NodeId {
    s.try_into().unwrap()
}

fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap().as_millis() as u64
}
