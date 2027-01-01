use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, BufReader, Write},
    net::Shutdown,
    path::{Path, PathBuf},
    process::Command as Git,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, UNIX_EPOCH},
};

use stardust_core::{
    Attachment, Backend, Billing, Delivery, DeliveryKind, DiffStat, EdgeSpec, Engine, Engines,
    Event, EventKind, Failure, Job, JobId, JobSpec, JobStatus, Level, ModeSupport, Node, NodeId,
    NodeKind, NodeSpec, NodeStatus, Notice, PermissionMode, Problem, Project, ProjectId, Role,
    Scope, SecurityDefault, SessionId, Spent, ToolCall, ToolEnd, ToolKind, ToolStep, Usage,
    UsageRead, UsageWindow, Verdict, Warning, Workflow, Worktree, WorktreeId, WorktreeStatus,
    protocol::{
        AgentCommand, AgentCommands, BackendInfo, Branch, Command, ModelInfo, Reply, Request,
        ServerMessage, System, VERSION, socket_path,
    },
    run::{
        Abilities, Ask, Content, Id, Need, Order, Outcome, Outline, Parent, Report, Run, RunId,
        StepInfo, StepKind, Transcript, UNNAMED, Write as Told,
    },
};
use stardust_system::link::{Listener, Stream};

const RUNNING: JobId = JobId(4);
const REVIEW: JobId = JobId(1);

const COMMIT_A: &str = "4f1c9a7be2d05836ac91";
const COMMIT_B: &str = "b80e3d61f7a24c95de02";

struct State {
    jobs: Vec<Job>,
    events: Vec<Event>,
    system: System,
    clients: Vec<Stream>,
    sessions: Vec<Run>,
    externals: Vec<Run>,
    inside: HashMap<(SessionId, Id), Transcript>,
    truncated: bool,
    projects: Vec<Project>,
    security: SecurityDefault,
    mode: PermissionMode,
    needs: Vec<(JobId, Id, Need)>,
    asked: u32,
}

fn externals() -> Vec<Run> {
    if !env::args().any(|a| a == "--externos") {
        return vec![];
    }
    let can = Abilities {
        say: true,
        interrupt: true,
        answer: true,
        approve: true,
        decide: false,
        retry: true,
        cancel: true,
    };
    let deploy = r#"
{"type":"step","step":{"id":"build","name":"Compilar la web","kind":"command"}}
{"type":"step","step":{"id":"revisor","name":"Revisor","kind":"agent"}}
{"type":"step","step":{"id":"web","name":"Publicar en producción","kind":"agent"}}
{"type":"link","link":{"from":"build","to":"revisor"}}
{"type":"link","link":{"from":"revisor","to":"web"}}
{"type":"started","step":"build","attempt":1}
{"type":"ended","step":"build","attempt":1,"outcome":"done","result":"42 páginas"}
{"type":"started","step":"revisor","attempt":1}
{"type":"need","step":"revisor","attempt":1,"need":{"id":"rama","ask":{"type":"questions","questions":["¿Qué rama comparo?"]}}}
{"type":"started","step":"web","attempt":1}
{"type":"write","step":"web","attempt":1,"write":{"type":"entry","position":0,"id":"m0","change":{"type":"add","content":{"type":"person","text":"Publica la versión nueva"}}}}
{"type":"write","step":"web","attempt":1,"write":{"type":"entry","position":1,"id":"m1","change":{"type":"add","content":{"type":"agent","text":"Lista: [vista previa](https://example.com/previa), [local](file:///etc/passwd), [sin cifrar](http://example.com) y [ruta](src/main.rs)."}}}}
{"type":"write","step":"web","attempt":1,"write":{"type":"entry","position":2,"id":"m2","change":{"type":"add","content":{"type":"tool","kind":"run","tool":"sh","detail":"make publicar --simular"}}}}
{"type":"need","step":"web","attempt":1,"need":{"id":"publicar","ask":{"type":"approve"}}}"#;
    let gone = r#"
{"type":"step","step":{"id":"tests","name":"Pruebas","kind":"command"}}
{"type":"started","step":"tests","attempt":1}
{"type":"disconnected"}"#;
    let all = [
        (1, "ci", "Pruebas nocturnas", gone, Abilities::default()),
        (2, "despliegue", "Publicar la web", deploy, can),
    ];
    let run = |(id, program, title, reports, can): (u32, &str, &str, &str, Abilities)| {
        let at = now() - 90_000 * u64::from(3 - id);
        let mut run =
            Run::new(RunId::External(id), Some(program.into()), title.into(), can, at).unwrap();
        for line in reports.trim().lines() {
            let report: Report = serde_json::from_str(line).unwrap();
            let report = match report {
                Report::Started { step, attempt, .. } => Report::Started { step, attempt, at },
                other => other,
            };
            run.apply(report).unwrap();
        }
        run
    };
    all.map(run).into()
}

fn shares_session() -> bool {
    env::args().any(|a| a == "--sesion-del-equipo")
}

fn sessions_wanted() -> bool {
    env::args().any(|a| a == "--sesiones")
}

fn talks() -> Vec<Run> {
    let claude = Engine::new(Backend::Claude, Some("claude-opus-5-6")).with_effort(Some("high"));
    let codex = Engine::new(Backend::Codex, Some("gpt-6.3-astra"));
    let all = [
        (1, 1, "El token caduca antes de tiempo", claude.clone(), "claude-opus-5-6"),
        (2, 1, "Ordenar los pagos por fecha", codex, "gpt-6.3-astra"),
        (3, 2, "Cambiar el color del botón", claude, "claude-opus-5-6"),
    ];
    if sessions_wanted() { all.map(talk).into() } else { vec![] }
}

fn talk((id, tree, title, engine, model): (u32, u32, &str, Engine, &str)) -> Run {
    let (id, at) = (SessionId(id), 1_798_000_000_000);
    let can = Abilities { say: true, interrupt: true, decide: true, ..Abilities::default() };
    let mut run = Run::new(id.into(), None, title.into(), can, at).unwrap();
    let chat = StepInfo {
        id: Id::chat(),
        parent: None,
        name: engine.backend.label().into(),
        kind: StepKind::Agent,
        engine: Some(engine),
        worktree: Some(WorktreeId(tree)),
    };
    let (step, attempt) = (Id::chat(), 1);
    for report in [
        Report::Step { step: chat.clone() },
        Report::Started { step: step.clone(), attempt, at },
        Report::Progress {
            step,
            attempt,
            model: Some(model.into()),
            tokens: Some(18_400),
            cost_usd: Some(0.42),
            log_lines: None,
        },
    ] {
        run.apply(report).unwrap();
    }
    let ok = tool_end(false);
    let files = if id.0 == 1 { vec![] } else { samples() };
    tell(&mut run, |t| vec![t.starting(at)]);
    tell(&mut run, |t| vec![t.adding(Content::Person { text: title.into(), files })]);
    if id.0 != 1 {
        tell(&mut run, |t| t.saying(ANSWER));
        tell(&mut run, |t| {
            vec![working_step(t, "suyo", ToolKind::Subagent, "Agent", "Ordenar las pruebas")]
        });
        tell(&mut run, |t| t.ending(&own("suyo"), ok).into_iter().collect());
        tell(&mut run, |t| t.saying("Listo."));
        tell(&mut run, |t| {
            t.finishing(Outcome::Done, Some(0.42), at + 95_000).into_iter().collect()
        });
        return run;
    }
    for (ix, detail) in SUBAGENTS.into_iter().enumerate() {
        let id = own(&format!("sub-{ix}"));
        tell(&mut run, |t| t.saying(&ANSWER.repeat(4)));
        tell(&mut run, |t| vec![working_step(t, id.as_str(), ToolKind::Subagent, "Agent", detail)]);
        let step = StepInfo {
            id: id.clone(),
            parent: Some(Parent { step: Id::chat(), attempt }),
            name: if detail.is_empty() { UNNAMED } else { detail }.into(),
            engine: None,
            worktree: None,
            ..chat.clone()
        };
        run.apply(Report::Step { step }).unwrap();
        run.apply(Report::Started { step: id, attempt, at }).unwrap();
    }
    for (id, failed) in [("bien", false), ("mal", true)] {
        tell(&mut run, |t| vec![working_step(t, id, ToolKind::Subagent, "Agent", "ls")]);
        tell(&mut run, |t| t.ending(&own(id), tool_end(failed)).into_iter().collect());
    }
    run
}

const SUBAGENTS: [&str; 5] = [
    "Revisar los tests",
    "Buscar todos los usos de token en el proyecto",
    "",
    "Comparar con main",
    "Leer la documentación",
];

fn own(id: &str) -> Id {
    id.try_into().unwrap()
}

fn transcript(run: &Run) -> &Transcript {
    let chat = run.step(&Id::chat()).and_then(|step| step.current());
    chat.and_then(|now| now.transcript()).unwrap()
}

fn tell(run: &mut Run, say: impl FnOnce(&Transcript) -> Vec<Told>) -> Vec<Told> {
    let writes = say(transcript(run));
    for write in &writes {
        let write = Report::Write { step: Id::chat(), attempt: 1, write: write.clone() };
        run.apply(write).unwrap();
    }
    writes
}

fn working_step(talk: &Transcript, id: &str, kind: ToolKind, tool: &str, detail: &str) -> Told {
    let (tool, detail) = (tool.into(), detail.into());
    talk.calling(
        id,
        ToolCall { kind, tool, detail, started_at: Some(now()), ..ToolCall::default() },
    )
}

fn tool_end(failed: bool) -> ToolEnd {
    ToolEnd::new(Some(now()), failed)
}

fn inside(subagent: &str) -> Transcript {
    let asked = "Revisa los tests de src/auth y dime cuáles fallan. No cambies nada.";
    let mut talk = Transcript::default();
    let mut put = |say: &dyn Fn(&Transcript) -> Vec<Told>| {
        for write in say(&talk) {
            talk.write(write).unwrap();
        }
    };
    let used = |id: &'static str, kind, tool: &'static str, detail: &'static str| {
        move |t: &Transcript| vec![working_step(t, id, kind, tool, detail)]
    };
    let ended = |id: &'static str, failed| {
        move |t: &Transcript| t.ending(&own(id), tool_end(failed)).into_iter().collect::<Vec<_>>()
    };
    put(&|t| vec![t.starting(now() - 48_000)]);
    put(&|t| vec![t.adding(Content::Person { text: asked.into(), files: vec![] })]);
    put(&|t| t.saying("Miro primero qué pruebas hay en `src/auth`."));
    put(&used("lee", ToolKind::Read, "Read", "src/auth/deviceFlow.test.ts"));
    put(&ended("lee", false));
    put(&used("busca", ToolKind::Search, "Grep", "ttl"));
    put(&ended("busca", false));
    put(&used("falla", ToolKind::Run, "Bash", "cargo test auth"));
    put(&ended("falla", true));
    put(&|t| t.saying(ANSWER));
    put(&used("nieta", ToolKind::Subagent, "Agent", "Comprobar la caducidad"));
    if subagent.starts_with("sub") {
        put(&used("prueba", ToolKind::Run, "Bash", "cargo test"));
    } else {
        put(&ended("nieta", false));
        put(&|t| t.saying("Fallan **dos** pruebas de caducidad."));
        put(&|t| t.finishing(Outcome::Done, None, now()).into_iter().collect());
    }
    talk
}

fn offered(backend: Backend, repo: &str, commands: Vec<AgentCommand>) -> AgentCommands {
    AgentCommands { backend, repo: format!("/repos/{repo}").into(), commands }
}

fn commands() -> Vec<AgentCommand> {
    let command = |(name, description): (&str, Option<&str>)| AgentCommand {
        name: name.into(),
        description: description.map(Into::into),
    };
    let long = "Revisa los cambios de la rama y propone arreglos, uno por uno, con su prueba, su \
                explicación y un resumen final de lo que queda por hacer antes de entregar";
    [
        ("/compact", Some("Resume la conversación para liberar contexto")),
        ("/init", Some("Crea las instrucciones del proyecto")),
        ("/code-review", Some(long)),
        ("/context", None),
        ("/cost", None),
        ("/plugin:publicar", Some("Publica una versión")),
        ("/review", None),
        ("/security-review", None),
        ("/simplify", None),
        ("/verify", None),
    ]
    .map(command)
    .into()
}

fn repo(name: &str) -> PathBuf {
    PathBuf::from(env::var_os("REPOS").unwrap_or("/repos".into())).join(name)
}

fn projects() -> Vec<Project> {
    let project = |(id, name): (u32, &str)| Project {
        id: ProjectId(id),
        name: name.into(),
        repo: repo(name),
        created_at: 0,
        defaults: Default::default(),
    };
    if let Ok(names) = env::var("PROJECTS") {
        let names = names.split(',').filter(|name| !name.is_empty());
        return (1..).zip(names).map(project).collect();
    }
    if sessions_wanted() { [(1, "payments-api"), (2, "web")].map(project).into() } else { vec![] }
}

fn base(repo: &Path) -> Option<String> {
    let told = Git::new("git").arg("-C").arg(repo).args(["rev-parse", "main"]).output().ok()?;
    let commit = String::from_utf8(told.stdout).ok()?.trim().to_owned();
    (commit.len() == 40).then_some(commit)
}

fn worktrees(jobs: &[Job]) -> Vec<Worktree> {
    let tree = |project: Project| Worktree {
        id: WorktreeId(project.id.0),
        in_place: project.id.0 == 1,
        unprepared: false,
        path: if project.id.0 == 1 { project.repo.clone() } else { project.repo.join("copia") },
        branch: if project.id.0 == 1 { "main" } else { "stardust/token" }.into(),
        base: base(&project.repo).unwrap_or_else(|| "a".repeat(40)),
        repo: project.repo,
        base_branch: "main".into(),
        tip: "b".repeat(40),
        diff: match project.id.0 {
            1 => DiffStat::default(),
            _ => DiffStat { files: 3, added: 24, removed: 6 },
        },
        status: WorktreeStatus::Free,
        working: Default::default(),
        job: None,
        ready: true,
        unsaved: false,
        deliveries: vec![],
        created_at: 0,
    };
    let mut trees: Vec<_> = projects().into_iter().map(tree).collect();
    let (id, repo) = (ProjectId(1), repo("payments-api"));
    let like = trees.first().cloned().unwrap_or_else(|| {
        tree(Project { id, name: String::new(), repo, created_at: 0, defaults: Default::default() })
    });
    trees.extend(jobs.iter().filter_map(|job| {
        let last = job.folder_of(&job.nodes.last()?.spec.id).as_str();
        let id = WorktreeId(100 + job.id.0);
        let path = like.repo.join(format!("wf-{}", job.id.0)).join(last);
        let result = match job.spec.delivery {
            DeliveryKind::Merge => COMMIT_B,
            DeliveryKind::PullRequest => "https://github.com/dev/design-system/pull/128",
        };
        let delivery = Delivery::new(job.spec.delivery, COMMIT_B.into(), result.into(), None, 0);
        let deliveries = if job.status() == JobStatus::Completed { vec![delivery] } else { vec![] };
        Some(Worktree { id, path, job: Some(job.id), in_place: false, deliveries, ..like.clone() })
    }));
    trees
}

fn main() -> io::Result<()> {
    let runtime = stardust_system::runtime().expect("falta la carpeta de la sesión");
    assert!(!runtime.starts_with("/run"), "usa un XDG_RUNTIME_DIR temporal, no el de la sesión");
    let socket = socket_path(&runtime);
    let listener = Listener::bind(&socket).map_err(io::Error::other)?;

    let mut sample = State::sample();
    if env::args().any(|a| a == "--vacio") {
        (sample.jobs, sample.events) = (vec![], vec![]);
        sample.system.running_nodes = 0;
    }
    if env::args().any(|a| a == "--como-windows") {
        sample.follow_modes();
        sample.events.push(Event {
            seq: sample.events.len() as u64,
            at: now(),
            about: SessionId(1).into(),
            kind: EventKind::System,
            notice: Notice::SandboxUnavailable { scope: Scope::Session },
        });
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
    loop {
        let (stream, state) = (listener.accept()?, state.clone());
        thread::spawn(move || {
            if let Err(e) = serve(stream, &state) {
                eprintln!("cliente: {e}");
            }
        });
    }
}

fn serve(mut stream: Stream, state: &Mutex<State>) -> io::Result<()> {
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
        let result = match state.jail_fails(&command) {
            true => Err(Problem::SandboxFailed.into()),
            false => state.run(command).map_err(Failure::other),
        };
        send(&mut stream, &ServerMessage::Reply { id, result })?;
        if subscribe {
            state.clients.push(stream.try_clone()?);
        }
    }
    Ok(())
}

fn send(stream: &mut Stream, message: &ServerMessage) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn phase(step: &Id) -> Result<NodeId, String> {
    NodeId::try_from(step.as_str()).map_err(|_| format!("no existe {step}"))
}

fn live(state: &Mutex<State>) {
    for i in 1..=u64::MAX {
        thread::sleep(Duration::from_millis(300));
        let mut state = state.lock().unwrap();
        let Some(ix) = state.jobs.iter().position(|w| w.id == RUNNING) else { continue };
        let node = state.jobs[ix].node_mut(&id("implement")).unwrap();
        if node.status != NodeStatus::Running {
            continue;
        }
        node.log_lines += 3;
        if i % 10 == 0 {
            node.spent += Spent { tokens: Some(420), cost_usd: Some(0.004) };
            let detail = format!("docs/rfc-09.md · bloque {}", i / 10);
            let open = node.steps.iter().filter(|step| step.call.ended.is_none());
            let open: Vec<_> = open.map(|step| step.id.clone()).collect();
            let mut writes: Vec<_> =
                open.iter().filter_map(|id| node.end(id, tool_end(false))).collect();
            let next = step("Edit", &detail, now(), None);
            writes.push(node.begin(format!("implement:{}", node.tools()), next.call));
            let (run, attempt) = (RUNNING.into(), node.attempt);
            let step = own("implement");
            state.broadcast(&ServerMessage::Writes { run, step, attempt, writes });
            state.event(RUNNING.0, "implement", EventKind::Tool, &detail);
        }
        state.system.available_mb = 2900 + i % 7 * 40;
        let system = state.system;
        state.broadcast_job(ix);
        state.broadcast(&ServerMessage::System { system });
    }
}

impl State {
    fn run(&mut self, command: Command) -> Result<Reply, String> {
        let position = |wfs: &[Job], id: JobId| {
            wfs.iter().position(|w| w.id == id).ok_or(format!("no existe {id}"))
        };
        let mut changed = None;
        match command {
            Command::Subscribe => {
                return Ok(Reply::State {
                    events: self.events.clone(),
                    system: self.system,
                    runs: self
                        .sessions
                        .iter()
                        .map(|run| run.outline().into())
                        .chain(self.externals.iter().map(|run| run.outline().into()))
                        .chain(self.jobs.iter().map(|job| self.outline(job)))
                        .collect(),
                    projects: self.projects.clone(),
                    worktrees: worktrees(&self.jobs),
                    commands: vec![
                        offered(Backend::Claude, "payments-api", commands()),
                        offered(Backend::Claude, "web", commands().split_off(4)),
                    ],
                    tasks: vec![],
                    security: self.security,
                    permission_mode: self.mode,
                    watched: vec![],
                });
            }
            Command::Create { spec } => {
                if !spec.repo.join(".git").exists() {
                    return Err(format!("{} no es un repositorio git", spec.repo.display()));
                }
                let id = JobId(self.jobs.last().map_or(1, |w| w.id.0 + 1));
                let job = Job::new(id, spec, now()).map_err(|e| e.to_string())?;
                self.jobs.push(job);
                self.event(id.0, "context", EventKind::Spawn, "job creado");
                self.broadcast_job(self.jobs.len() - 1);
                return Ok(Reply::Created { run: id.into() });
            }
            Command::Order { run: RunId::Workflow(job), order } => {
                let ix = position(&self.jobs, job)?;
                match order {
                    Order::Approve { step, commit, .. } => {
                        let current =
                            &self.jobs[ix].node(&phase(&step)?).map_err(|e| e.to_string())?.commit;
                        if *current != commit {
                            return Err("el gate ya tiene otro commit".into());
                        }
                        self.jobs[ix].approve(&phase(&step)?, now()).map_err(|e| e.to_string())?;
                        let worktree =
                            worktrees(&self.jobs).into_iter().find(|w| w.job == Some(job));
                        if let Some(worktree) = worktree {
                            self.broadcast(&ServerMessage::Worktree { worktree });
                        }
                        self.event(job.0, step.as_str(), EventKind::Merged, "trabajo entregado");
                    }
                    Order::Reject { step, reason, .. } => {
                        self.jobs[ix]
                            .reject(&phase(&step)?, reason, now())
                            .map_err(|e| e.to_string())?;
                    }
                    Order::Retry { step } => {
                        self.jobs[ix].retry(&phase(&step)?).map_err(|e| e.to_string())?;
                        self.event(job.0, step.as_str(), EventKind::Retry, "vuelve a la cola");
                    }
                    Order::Cancel => {
                        let wf = &mut self.jobs[ix];
                        for node in wf.recover(now()) {
                            wf.node_mut(&node).unwrap().error = Some(Problem::Stopped.into());
                        }
                        self.event(job.0, "implement", EventKind::Cancelled, "detenido por ti");
                    }
                    Order::Answer { step, text, .. } => {
                        let wf = &mut self.jobs[ix];
                        wf.retry(&phase(&step)?).map_err(|e| e.to_string())?;
                        wf.node_mut(&phase(&step)?)
                            .map_err(|e| e.to_string())?
                            .directives
                            .push(text);
                    }
                    Order::Decide { need, .. } => {
                        self.needs.retain(|(of, _, known)| (*of, &known.id) != (job, &need));
                    }
                    Order::Say { .. } | Order::Interrupt { .. } => {
                        return Err("no admite eso".into());
                    }
                }
                changed = Some(ix);
            }
            Command::Order { run: run @ RunId::External(_), order } => {
                let found = self.externals.iter_mut().find(|known| known.id() == run);
                let known = found.ok_or("no existe")?;
                known.accepts(&order).map_err(|e| e.to_string())?;
                if let Order::Answer { step, need, .. }
                | Order::Approve { step, need, .. }
                | Order::Reject { step, need, .. } = order
                {
                    known
                        .apply(Report::Settled { step, attempt: 1, need })
                        .map_err(|e| e.to_string())?;
                    let known = known.outline();
                    self.broadcast(&ServerMessage::Run(known.into()));
                }
            }
            Command::Follow { run: run @ RunId::External(_), step } => {
                let known = self.externals.iter().find(|known| known.id() == run);
                let known = known.and_then(|run| run.step(&step)).ok_or("no existe")?;
                let transcript = known.current().and_then(|now| now.transcript()).cloned();
                let (transcript, offered) = (transcript.unwrap_or_default(), true);
                return Ok(Reply::Transcript { attempt: 1, transcript, offered });
            }
            Command::Delete { run: run @ RunId::External(_) } => {
                self.externals.retain(|known| known.id() != run);
                self.broadcast(&ServerMessage::RunRemoved { run });
            }
            Command::Delete { run: RunId::Workflow(job) } => {
                let ix = position(&self.jobs, job)?;
                self.jobs.remove(ix);
                self.broadcast(&ServerMessage::RunRemoved { run: job.into() });
            }
            Command::Instruct { run: RunId::Workflow(job), step, text } => {
                let ix = position(&self.jobs, job)?;
                let target = self.jobs[ix].node_mut(&phase(&step)?).map_err(|e| e.to_string())?;
                target.directives.push(text);
                changed = Some(ix);
            }
            Command::Backends => {
                let info = |(backend, problem): (_, Option<&str>)| BackendInfo {
                    backend,
                    problem: problem.map(Failure::other),
                    session_problem: problem.map(Failure::other),
                    modes: modes(backend),
                    shared_session: shares_session() && backend == Backend::Claude,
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
                    efforts: ["low", "medium", "high", "xhigh"].map(Into::into).into(),
                    default_effort: Some("medium".into()),
                    ..ModelInfo::new(name, label, older)
                };
                let models = [
                    ("gpt-6.3-astra", "GPT-6.3-Astra", false),
                    ("gpt-6.2-sol", "GPT-6.2-Sol", false),
                    ("gpt-6-astra", "GPT-6-Astra", true),
                ];
                return Ok(Reply::Models { models: models.map(model).into() });
            }
            Command::Follow { run: RunId::Session(id), step } => {
                let run = self.session(id).ok_or("no existe la sesión")?;
                let codex = |engine: &Engine| engine.backend == Backend::Codex;
                let chat = run.step(&Id::chat()).and_then(|step| step.info.engine.as_ref());
                let (chat, offered) = (transcript(run).clone(), !chat.is_some_and(codex));
                let transcript = match step.as_str() {
                    "chat" => chat,
                    "sub-3" | "mal" => Transcript::default(),
                    _ if !offered => Transcript::default(),
                    name => {
                        let known = self.inside.entry((id, step.clone()));
                        known.or_insert_with(|| inside(name)).clone()
                    }
                };
                return Ok(Reply::Transcript { attempt: 1, transcript, offered });
            }
            Command::Follow { run: RunId::Workflow(job), step } => {
                let ix = position(&self.jobs, job)?;
                let node = self.jobs[ix].node(&phase(&step)?).map_err(|e| e.to_string())?;
                let (attempt, transcript) = (node.attempt, node.transcript());
                return Ok(Reply::Transcript { attempt, transcript, offered: true });
            }
            Command::Leave { .. } => {}
            Command::Models { backend: Backend::Claude } => {
                let model = |(name, label): (&str, &str)| ModelInfo {
                    efforts: ["low", "medium", "high", "xhigh", "max"].map(Into::into).into(),
                    default_effort: Some("medium".into()),
                    ..ModelInfo::new(name, label, false)
                };
                let models = [
                    ("", ""),
                    ("claude-fable-5-2", "Fable 5.2"),
                    ("claude-opus-5-6", "Opus 5.6"),
                    ("claude-sonnet-5-6", "Sonnet 5.6"),
                    ("claude-haiku-5-5", "Haiku 5.5"),
                ];
                return Ok(Reply::Models { models: models.map(model).into() });
            }
            Command::Models { .. } => return Err("no está instalado".into()),
            Command::Usage { backend } => {
                let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
                let window = |minutes, scope: Option<&str>, used, left| UsageWindow {
                    minutes: Some(minutes),
                    scope: scope.map(Into::into),
                    used: Some(used),
                    resets_at: Some(now + left),
                };
                let usage = match backend {
                    Backend::Claude => Usage {
                        plan: Some("Max".into()),
                        billing: Billing::Subscription,
                        windows: vec![
                            window(300, None, 62, 12_000),
                            window(10_080, None, 24, 300_000),
                            window(10_080, Some("Fable"), 100, 300_000),
                        ],
                        note: None,
                    },
                    Backend::Codex => Usage {
                        plan: Some("Plus".into()),
                        billing: Billing::Subscription,
                        windows: vec![
                            window(300, None, 91, 2_400),
                            window(10_080, None, 78, 90_000),
                        ],
                        note: None,
                    },
                    _ => return Err("no está instalado".into()),
                };
                return Ok(Reply::Usage { read: UsageRead { at: now * 1000, usage } });
            }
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
            Command::ReadLog { run: RunId::Workflow(job), step, start, count } => {
                let ix = position(&self.jobs, job)?;
                let total =
                    self.jobs[ix].node(&phase(&step)?).map_err(|e| e.to_string())?.log_lines;
                let end = (start + count as u64).min(total);
                return Ok(Reply::Log {
                    start,
                    total,
                    lines: (start..end).map(log_line).collect(),
                });
            }
            Command::ReadDiff { run: RunId::Workflow(job), step } => {
                let ix = position(&self.jobs, job)?;
                let shown = self.jobs[ix].node(&phase(&step)?).map_err(|e| e.to_string())?;
                let commit = shown.commit.clone().unwrap_or_default();
                let text = if step.as_str() == "firma" { big_diff() } else { DIFF.into() };
                return Ok(Reply::Diff { commit, text, truncated: self.truncated });
            }
            Command::ReadWorktreeDiff { .. } => {
                let commit = "b".repeat(40);
                return Ok(Reply::Diff { commit, text: DIFF.into(), truncated: false });
            }
            Command::Branches { .. } => {
                let branch = |name: &str| Branch { name: name.into(), worktree: None };
                let branches = ["main", "pagos-v2", "arreglar-token"].map(branch).into();
                return Ok(Reply::Branches { current: Some("main".into()), branches });
            }
            Command::SetEngine { run: RunId::Session(session), engine, .. } => {
                let run = self.session(session).ok_or("no existe la sesión")?;
                let info = run.step(&Id::chat()).unwrap().info.clone();
                let step = StepInfo { engine: Some(engine), ..info };
                self.change(session, Report::Step { step })?;
            }
            Command::Secure { run: RunId::Workflow(job), attempts } => {
                let ix = position(&self.jobs, job)?;
                self.jobs[ix].secure(attempts).map_err(|e| e.to_string())?;
                self.event(job.0, "security", EventKind::Directive, "fase de seguridad");
                changed = Some(ix);
            }
            Command::SetSecurityDefault { security } => {
                self.security = security;
                self.broadcast(&ServerMessage::SecurityDefault { security });
            }
            Command::SetPermissionDefault { mode } => {
                self.mode = mode;
                self.broadcast(&ServerMessage::PermissionDefault { mode });
                self.follow_modes();
            }
            Command::SetMode { run: RunId::Session(session), mode } => {
                let resolved = mode.unwrap_or(self.inherited(session));
                self.change(session, Report::Mode { mode: resolved, own: mode.is_some() })?;
            }
            Command::SetMode { run: RunId::Workflow(job), mode } => {
                let ix = position(&self.jobs, job)?;
                self.jobs[ix].spec.permission_mode = mode;
                changed = Some(ix);
            }
            Command::Order { run: RunId::Session(session), order: Order::Decide { need, .. } } => {
                let step = Id::chat();
                self.change(session, Report::Settled { step, attempt: 1, need })?;
            }
            Command::Open { engine, text, mode, .. } => {
                let id = self.sessions.iter().map(|run| match run.id() {
                    RunId::Session(id) => id.0,
                    _ => 0,
                });
                let id = id.max().unwrap_or_default() + 1;
                self.sessions.push(talk((id, 1, &text, engine, "claude-opus-5-6")));
                let id = SessionId(id);
                let resolved = mode.unwrap_or(self.inherited(id));
                self.change(id, Report::Mode { mode: resolved, own: mode.is_some() })?;
                return Ok(Reply::Created { run: id.into() });
            }
            Command::UpdateProject { project, name, defaults } => {
                let known = self.projects.iter_mut().find(|known| known.id == project);
                let known = known.ok_or("no existe el proyecto")?;
                (known.name, known.defaults) = (name, defaults);
                let project = known.clone();
                self.broadcast(&ServerMessage::Project { project });
                self.follow_modes();
            }
            Command::Rename { run: RunId::Session(session), title } => {
                self.change(session, Report::Title { title })?;
            }
            Command::Archive { run: RunId::Session(session), archived } => {
                self.change(session, Report::Archived { archived })?;
            }
            Command::Order { run: RunId::Session(session), order: Order::Interrupt { .. } } => {
                let run = self.session(session).ok_or("no existe la sesión")?;
                let write = transcript(run).finishing(Outcome::Stopped, None, now());
                if let Some(write) = write {
                    self.change(session, Report::Write { step: Id::chat(), attempt: 1, write })?;
                }
            }
            Command::Delete { run: RunId::Session(session) } => self.remove(session),
            Command::RetireWorktree { worktree } | Command::DiscardWorktree { worktree } => {
                let mut all = worktrees(&self.jobs).into_iter();
                let known = all.find(|w| w.id == worktree).ok_or("no existe el worktree")?;
                let status = WorktreeStatus::Retired;
                let worktree = Worktree { ready: false, status, ..known };
                self.broadcast(&ServerMessage::Worktree { worktree });
            }
            Command::CreateProject { .. }
            | Command::CloneProject { .. }
            | Command::CancelClone { .. }
            | Command::RemoveProject { .. }
            | Command::Order { .. }
            | Command::Queue { .. }
            | Command::Rename { .. }
            | Command::Secure { .. }
            | Command::SetEngine { .. }
            | Command::SetMode { .. }
            | Command::Instruct { .. }
            | Command::ReadLog { .. }
            | Command::ReadDiff { .. }
            | Command::Deliver { .. }
            | Command::StartTask { .. }
            | Command::StopTask { .. }
            | Command::SkipSetup { .. }
            | Command::ReadOutput { .. }
            | Command::Archive { .. } => {
                return Err("el daemon de mentira no tiene proyectos ni sesiones".into());
            }
            Command::ForgetWatched { .. } => {}
            Command::Shutdown => std::process::exit(0),
        }
        if let Some(ix) = changed {
            self.broadcast_job(ix);
        }
        Ok(Reply::Done)
    }

    fn jail_fails(&self, command: &Command) -> bool {
        let Command::Open { mode, .. } = command else { return false };
        env::args().any(|a| a == "--sin-jaula") && mode.unwrap_or(self.mode).uses_sandbox()
    }

    fn inherited(&self, session: SessionId) -> PermissionMode {
        let tree = self.session(session).and_then(|run| run.step(&Id::chat())?.info.worktree);
        let tree = worktrees(&self.jobs).into_iter().find(|known| Some(known.id) == tree);
        let project = tree.and_then(|tree| self.projects.iter().find(|p| p.owns(&tree.repo)));
        project.and_then(|project| project.defaults.permission_mode).unwrap_or(self.mode)
    }

    fn follow_modes(&mut self) {
        let inherit: Vec<_> = self.sessions.iter().filter(|run| !run.own_mode()).collect();
        let ids: Vec<_> = inherit.into_iter().map(Run::id).collect();
        for id in ids {
            let RunId::Session(id) = id else { continue };
            let mode = self.inherited(id);
            let _ = self.change(id, Report::Mode { mode, own: false });
        }
        (0..self.jobs.len()).for_each(|ix| self.broadcast_job(ix));
    }

    fn outline(&self, job: &Job) -> Outline {
        let mut outline = Outline::from(job);
        let own = job.spec.permission_mode;
        let mode = own.unwrap_or(self.mode);
        let _ = outline.run.apply(Report::Mode { mode, own: own.is_some() });
        for (_, step, need) in self.needs.iter().filter(|(of, ..)| *of == job.id) {
            let attempt = outline.run.step(step).map_or(1, |step| step.attempts.len() as u32);
            let (step, need) = (step.clone(), need.clone());
            let _ = outline.run.apply(Report::Need { step, attempt, need });
        }
        outline
    }

    fn need(&mut self, what: &str) -> Option<Need> {
        let (tool, detail) = match what {
            "orden" => ("Bash", "npm install && npm run build".into()),
            "lineas" => ("Bash", SCRIPT.into()),
            "larga" => ("Bash", format!("{}… [+2314]", SCRIPT.repeat(3).trim_end())),
            "cambio" => ("Edit", "/home/dev/web/src/ajustes.ts\nnew_string:\nconst ttl = 600;\n\nold_string: const ttl = 300;".into()),
            "fase" => ("Command", "pnpm install --frozen-lockfile\npnpm check".into()),
            _ => return None,
        };
        self.asked += 1;
        let allow_session = what != "fase";
        let ask = Ask::Permission { tool: tool.into(), detail, allow_session };
        let id = format!("pide-{}", self.asked).try_into().ok()?;
        Some(Need { id, at: now(), ask, settled: false })
    }

    fn asks(&mut self, line: &str) -> Option<()> {
        let (of, what) = line.strip_prefix("pide ")?.split_once(' ')?;
        let need = self.need(what)?;
        if let Some(job) = of.strip_prefix('w') {
            let job = JobId(job.parse().ok()?);
            let ix = self.jobs.iter().position(|known| known.id == job)?;
            let node = self.jobs[ix].nodes.iter().find(|n| n.status == NodeStatus::Running)?;
            self.needs.push((job, (&node.spec.id).into(), need));
            self.broadcast_job(ix);
            return Some(());
        }
        let step = Id::chat();
        self.change(SessionId(of.parse().ok()?), Report::Need { step, attempt: 1, need }).ok()
    }

    fn session(&self, id: SessionId) -> Option<&Run> {
        self.sessions.iter().find(|run| run.id() == id.into())
    }

    fn change(&mut self, id: SessionId, report: Report) -> Result<(), String> {
        let found = self.sessions.iter_mut().find(|run| run.id() == id.into());
        let run = found.ok_or("no existe la sesión")?;
        run.apply(report).map_err(|e| e.to_string())?;
        let run = run.outline();
        self.broadcast(&ServerMessage::Run(run.into()));
        Ok(())
    }

    fn remove(&mut self, id: SessionId) {
        self.sessions.retain(|run| run.id() != id.into());
        self.broadcast(&ServerMessage::RunRemoved { run: id.into() });
    }

    fn say(&mut self, say: impl FnOnce(&Transcript) -> Vec<Told>) {
        let Some(run) = self.sessions.first_mut() else { return };
        let writes = tell(run, say);
        let (id, outline) = (run.id(), run.outline());
        self.broadcast(&ServerMessage::Writes { run: id, step: Id::chat(), attempt: 1, writes });
        self.broadcast(&ServerMessage::Run(outline.into()));
    }

    fn say_inside(&mut self, say: impl FnOnce(&Transcript) -> Vec<Told>) {
        let (session, step) = (SessionId(1), own("sub-0"));
        let known = self.inside.entry((session, step.clone()));
        let talk = known.or_insert_with(|| inside("sub-0"));
        let writes = say(talk);
        for write in &writes {
            talk.write(write.clone()).unwrap();
        }
        let run = session.into();
        self.broadcast(&ServerMessage::Writes { run, step, attempt: 1, writes });
    }

    fn turn(&mut self, line: &str) -> Option<()> {
        let (order, id) = line.split_once(' ')?;
        let id = SessionId(id.parse().ok()?);
        let talk = transcript(self.session(id)?);
        let write = match order {
            "empieza" => talk.starting(now()),
            "termina" => talk.finishing(Outcome::Done, None, now())?,
            _ => return None,
        };
        self.change(id, Report::Write { step: Id::chat(), attempt: 1, write }).ok()
    }

    fn console(&mut self, line: &str) {
        match line {
            _ if self.turn(line).is_some() || self.asks(line).is_some() => {}
            "jaula" => {
                let failure = Failure::from(match shares_session() {
                    true => Problem::SandboxNeedsAccount { tool: Backend::Claude },
                    false => Problem::SandboxFailed,
                });
                self.say(|t| vec![t.adding(Content::Problem { failure })]);
                self.say(|t| t.finishing(Outcome::Failed, None, now()).into_iter().collect());
            }
            "trabaja" => {
                self.say(|t| t.finishing(Outcome::Done, None, now()).into_iter().collect());
                self.say(|t| vec![t.starting(now())]);
            }
            "avanza" => {
                let detail = format!("cargo test {}", now() % 1000);
                self.say_inside(|t| {
                    let open = t.entries.iter().rev().find(|entry| match &entry.content {
                        Content::Tool(call) => call.kind == ToolKind::Run && call.ended.is_none(),
                        _ => false,
                    });
                    open.and_then(|e| t.ending(&e.id, tool_end(false))).into_iter().collect()
                });
                self.say_inside(|t| t.saying("Sigue en verde. Voy con el resto."));
                self.say_inside(|t| {
                    vec![working_step(t, "prueba", ToolKind::Run, "Bash", &detail)]
                });
            }
            "rechaza" => {
                let claude = |model| Engine::new(Backend::Claude, Some(model));
                let (refused, kept) = (claude("claude-raro"), claude("claude-opus-5-6"));
                let notice = Notice::ModelRefused { refused, kept };
                self.say(|t| vec![t.adding(Content::Note { notice })]);
            }
            "commit" => {
                let Some(ix) = self.jobs.iter().position(|w| w.id == REVIEW) else { return };
                let gate = self.jobs[ix].node_mut(&id("firma")).unwrap();
                let other =
                    if gate.commit.as_deref() == Some(COMMIT_A) { COMMIT_B } else { COMMIT_A };
                gate.commit = Some(other.into());
                self.broadcast_job(ix);
            }
            "comandos" => {
                let commands = commands().into_iter().take(2).collect();
                let offered = offered(Backend::Codex, "payments-api", commands);
                self.broadcast(&ServerMessage::Commands { offered });
            }
            "ocupa" => {
                let mut worktree = worktrees(&self.jobs).swap_remove(0);
                worktree.status = WorktreeStatus::Busy;
                self.broadcast(&ServerMessage::Worktree { worktree });
            }
            "subagentes" => self.delegate(RUNNING, "implement", 3),
            "reparte" => {
                for (node, count) in [("api", 2), ("ui", 6)] {
                    self.delegate(JobId(9), node, count);
                }
                self.delegate(JobId(8), "paso-27", 7);
                self.delegate(JobId(1), "plan", 3);
            }
            "acaba" => {
                let ix = self.running();
                let node = self.jobs[ix].node_mut(&id("implement")).unwrap();
                let agents = node.steps.iter().filter(|s| s.call.kind == ToolKind::Subagent);
                let open: Vec<_> = agents.filter(|s| s.call.ended.is_none()).collect();
                if let Some(step) = open.first().map(|step| step.id.clone()) {
                    node.end(&step, tool_end(false));
                }
                self.broadcast_job(ix);
            }
            "paso" => {
                let ix = self.running();
                let job = &mut self.jobs[ix];
                let mut node = job.node(&id("approval")).unwrap().clone();
                node.spec.id = id(&format!("nuevo-{}", job.nodes.len()));
                node.spec.name = format!("Paso {}", job.nodes.len());
                let from = id("preflight");
                let to = node.spec.id.clone();
                job.spec.edges.push(EdgeSpec { from, to, label: "".into() });
                job.nodes.push(node);
                self.broadcast_job(ix);
            }
            "borra" => self.remove(SessionId(3)),
            "recorta" => self.truncated = !self.truncated,
            "cae" => {
                for client in self.clients.drain(..) {
                    let _ = client.shutdown(Shutdown::Both);
                }
            }
            _ => eprintln!("orden desconocida: {line}"),
        }
    }

    fn running(&self) -> usize {
        self.jobs.iter().position(|job| job.id == RUNNING).unwrap()
    }

    fn delegate(&mut self, job: JobId, step: &str, count: usize) {
        let Some(ix) = self.jobs.iter().position(|known| known.id == job) else { return };
        let node = self.jobs[ix].node_mut(&id(step)).unwrap();
        for _ in 0..count {
            let number = node.steps.len();
            let mut agent =
                self::step("Agent", &format!("Revisar el módulo {number}"), now(), None);
            agent.id = format!("{step}:{number}");
            agent.call.kind = ToolKind::Subagent;
            node.steps.push(agent);
        }
        self.broadcast_job(ix);
    }

    fn event(&mut self, job: u32, node: &str, kind: EventKind, message: &str) {
        let event = Event {
            seq: self.events.len() as u64,
            at: now(),
            about: (JobId(job), &id(node)).into(),
            kind,
            notice: Notice::Text { text: message.into() },
        };
        self.events.push(event.clone());
        self.broadcast(&ServerMessage::Event { event });
    }

    fn broadcast_job(&mut self, ix: usize) {
        self.broadcast(&ServerMessage::Run(self.outline(&self.jobs[ix])));
    }

    fn broadcast(&mut self, message: &ServerMessage) {
        self.clients.retain_mut(|client| send(client, message).is_ok());
    }

    fn sample() -> Self {
        let mut state = Self {
            jobs: vec![],
            events: vec![],
            system: System { running_nodes: 1, max_running: 3, available_mb: 3174, total_mb: 7782 },
            clients: vec![],
            sessions: talks(),
            externals: externals(),
            inside: HashMap::new(),
            truncated: false,
            projects: projects(),
            security: SecurityDefault::default(),
            mode: match env::args().any(|a| a == "--como-windows") {
                true => PermissionMode::Ask,
                false => PermissionMode::default(),
            },
            needs: vec![],
            asked: 0,
        };

        let mut oauth = custom_job(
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
        state.jobs.push(oauth);

        let mut stripe =
            job(2, "Webhooks de Stripe duplicados", "payments-api", DeliveryKind::Merge);
        stripe.spec.name.push_str("\u{1b}[31m\u{202e}");
        pass(&mut stripe, "context", 5_200, 4_100, (0, 0, 0), "Carrera reproducida en 12 ms.");
        pass(&mut stripe, "preflight", 5_200, 0, (0, 0, 0), "");
        let after = stripe.nodes.iter().filter_map(|n| n.ended_at).max().unwrap();
        for (from, ms, problem) in [
            (after + 1_000, 7_400, Problem::Stopped),
            (after + 12_000, 9_600, Problem::TimedOut { secs: 9 }),
        ] {
            let attempt = stripe.start(&id("implement"), from).unwrap();
            stripe.fail(&id("implement"), attempt, problem.into(), from + ms).unwrap();
            stripe.retry(&id("implement")).unwrap();
        }
        pass(&mut stripe, "implement", 11_800, 9_400, (2, 31, 9), "Un cerrojo por evento.");
        let attempt = stripe.start(&id("gate"), now() - 9_800).unwrap();
        stripe.node_mut(&id("gate")).unwrap().log_lines = 1_240;
        let tail = "ERR_DEADLOCK_TIMEOUT\n\
                     7 de 8 pruebas correctas\n  ✕ 50 entregas a la vez se procesan una sola vez"
            .into();
        let error = Problem::CommandEnded { code: Some(1), fixes: 3, tail };
        stripe.fail(&id("gate"), attempt, error.into(), now() - 96_000).unwrap();
        let gate = stripe.node_mut(&id("gate")).unwrap();
        gate.started_at = Some(now() - 250_000);
        for (round, from) in [(0u32, 250_000), (1, 198_000), (2, 146_000)] {
            let mut run = step("Comprobar", "pnpm check", now() - from, Some(14_000));
            run.id = format!("gate:{round}");
            run.call.ended = Some(ToolEnd { failed: true, ..run.call.ended.unwrap() });
            gate.steps.push(run);
            let mut fix = step("Corrección", "Codex", now() - from + 14_000, Some(36_000));
            fix.id = format!("gate/1/{}", round + 1);
            gate.steps.push(fix);
        }
        state.jobs.push(stripe);

        let mut export =
            job(3, "Exportar facturas a CSV", "payments-api", DeliveryKind::PullRequest);
        let attempt = export.start(&id("context"), now() - 200_000).unwrap();
        let questions = vec![
            "¿El CSV debe incluir las facturas anuladas? Hoy la pantalla las oculta, pero el \
             informe mensual las cuenta."
                .into(),
            "¿Separador de coma o de punto y coma? Excel en español espera punto y coma.".into(),
        ];
        export.ask(&id("context"), attempt, questions, now() - 125_000).unwrap();
        state.jobs.push(export);

        let mut limiter =
            job(4, "Límite de peticiones por cliente", "gateway", DeliveryKind::PullRequest);
        pass(
            &mut limiter,
            "context",
            12_300,
            2_900,
            (0, 0, 0),
            "Plan en cuatro pasos. El límite va por clave de API.",
        );
        pass(&mut limiter, "preflight", 6_300, 0, (0, 0, 0), "");
        limiter.start(&id("implement"), now() - 42_000).unwrap();
        let node = limiter.node_mut(&id("implement")).unwrap();
        node.log_lines = 100_000;
        node.spent = Spent { tokens: Some(1_900), cost_usd: Some(0.02) };
        node.steps.push(step("Read", "src/http/limits.rs", now() - 40_000, Some(120)));
        node.steps.push(step("Grep", "token_bucket", now() - 38_000, Some(2_300)));
        node.steps.push(step("Edit", "docs/rfc-09.md\u{1b}[2J\u{8}", now() - 30_000, None));
        for (ix, (detail, ms)) in [
            ("Buscar los límites que ya existen", Some(14_000)),
            ("Medir el coste por petición", None),
        ]
        .into_iter()
        .enumerate()
        {
            let mut agent = step("Task", detail, now() - 28_000 + ix as u64 * 2_000, ms);
            agent.id = format!("implement:agente-{ix}");
            agent.call.kind = ToolKind::Subagent;
            node.steps.push(agent);
        }
        node.directives.push("Compara con «leaky bucket» antes de decidir.".into());
        state.jobs.push(limiter);

        state.jobs.push(job(5, "Modo oscuro en los correos", "mailer", DeliveryKind::Merge));

        for (number, name, delivery) in [
            (6, "Publicar los tokens de diseño en cada fusión", DeliveryKind::PullRequest),
            (7, "Corregir la zona horaria de los informes", DeliveryKind::Merge),
        ] {
            let mut wf = job(number, name, "web", delivery);
            for node in wf.nodes.iter().map(|n| n.spec.id.clone()).collect::<Vec<_>>() {
                let tokens = if node.as_str().starts_with("gate") { 0 } else { 6_200 };
                pass(&mut wf, node.as_str(), 6_000, tokens, (4, 88, 12), "Hecho según el plan.");
            }
            wf.approve(&id("approval"), now() - number as u64 * 1_500_000).unwrap();
            state.jobs.push(wf);
        }

        state.jobs.push(busy_job());
        state.jobs.extend([(20, true), (21, false)].map(|(n, stuck)| secured_job(n, stuck)));
        let signed_out =
            Problem::SignedOut { tool: Backend::Claude, command: "claude auth login".into() };
        state.jobs.extend([broken_job(22, signed_out), cancelled_job(23)]);
        if env::args().any(|a| a == "--pasos") {
            state.jobs.push(long_job());
        }

        for (wf, node, kind, message) in [
            (6, "approval", EventKind::Merged, "PR en borrador abierto"),
            (4, "implement", EventKind::Started, "intento 1"),
            (1, "datos", EventKind::Handoff, "Base de datos → Comprobación"),
            (2, "gate", EventKind::Fault, "ERR_DEADLOCK_TIMEOUT (50 entregas a la vez)"),
            (1, "firma", EventKind::Gate, "a la espera de revisión"),
            (4, "implement", EventKind::Tool, "Edit docs/rfc-09.md\u{1b}[2J\u{8}"),
        ] {
            state.event(wf, node, kind, message);
        }
        state
    }
}

fn job(number: u32, name: &str, repo: &str, delivery: DeliveryKind) -> Job {
    let spec = JobSpec {
        name: name.into(),
        repo: self::repo(repo),
        base_branch: "main".into(),
        task: "…".into(),
        delivery,
        workflow: Workflow::standard("pnpm install", "pnpm check", &Engines::recommended()),
        permission_mode: None,
    };
    Job::new(JobId(number), spec, now() - 300_000).unwrap()
}

fn custom_job(
    number: u32,
    name: &str,
    nodes: &[(&str, &str, Role)],
    edges: &[(&str, &str, &str)],
) -> Job {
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
            needs_findings: None,
        })
        .collect();
    let edges = edges
        .iter()
        .map(|&(a, b, label)| EdgeSpec { from: id(a), to: id(b), label: label.into() })
        .collect();
    let spec = JobSpec {
        name: name.into(),
        repo: repo("payments-api"),
        base_branch: "main".into(),
        task: "…".into(),
        delivery: DeliveryKind::Merge,
        workflow: Workflow { name: "A medida".into(), nodes, edges },
        permission_mode: None,
    };
    Job::new(JobId(number), spec, now() - 300_000).unwrap()
}

fn busy_job() -> Job {
    let nodes = [
        ("plan", "Contexto", Role::Planner),
        ("api", "Servidor", Role::Backend),
        ("ui", "Interfaz", Role::Frontend),
        ("datos", "Base de datos", Role::Schema),
        ("textos", "Textos", Role::Backend),
        ("alcance", "Alcance", Role::Gate),
        ("cierre", "Aprobación", Role::Gate),
    ];
    let edges = [
        ("plan", "api", "rutas"),
        ("plan", "ui", "pantallas"),
        ("plan", "datos", "tablas"),
        ("plan", "textos", ""),
        ("plan", "alcance", ""),
        ("api", "cierre", ""),
        ("ui", "cierre", ""),
        ("datos", "cierre", ""),
        ("textos", "cierre", ""),
        ("alcance", "cierre", ""),
    ];
    let mut job = custom_job(9, "Cobros por suscripción", &nodes, &edges);
    pass(&mut job, "plan", 9_100, 8_400, (1, 12, 0), "Cuatro partes que pueden ir a la vez.");
    for (node, tool, detail) in
        [("api", "Edit", "src/cobros/suscripcion.rs"), ("ui", "Bash", "pnpm test tarjetas")]
    {
        job.start(&id(node), now() - 48_000).unwrap();
        let node = job.node_mut(&id(node)).unwrap();
        node.steps.push(step("Read", "docs/cobros.md", now() - 40_000, Some(900)));
        node.steps.push(step(tool, detail, now() - 12_000, None));
    }
    for (node, question) in [
        ("datos", "¿Las suscripciones canceladas se borran o se archivan?"),
        ("textos", "¿Se tutea a quien paga?"),
    ] {
        let attempt = job.start(&id(node), now() - 90_000).unwrap();
        job.ask(&id(node), attempt, vec![question.into()], now() - 60_000).unwrap();
    }
    pass(&mut job, "alcance", 160, 0, (1, 12, 0), "Lista para revisar.");
    job
}

const ASKED: &str = "Stardome, a security review, found problems that block. Fix them.\n\n\
    - src/facturas/buscar.ts:88 · Consulta insegura: la consulta se monta con texto que llega de \
    fuera.\n\nDo not silence the rules or remove tests.";

fn broken_job(number: u32, problem: Problem) -> Job {
    let mut job = secured_job(number, true);
    let node = job.security().unwrap().spec.id.clone();
    job.spec.name = "Cobrar facturas".into();
    let node = job.node_mut(&node).unwrap();
    node.steps.truncate(5);
    node.steps[4].call.ended.as_mut().unwrap().failed = true;
    let trouble = Failure(vec![Problem::FixFailed { round: 2 }, problem]);
    node.verdict.as_mut().unwrap().trouble = Some(trouble);
    job
}

fn cancelled_job(number: u32) -> Job {
    let mut job = secured_job(number, true);
    let node = job.security().unwrap().spec.id.clone();
    job.spec.name = "Anular facturas".into();
    let attempt = job.node(&node).unwrap().attempt + 1;
    job.retry(&node).unwrap();
    job.start(&node, now() - 9_000).unwrap();
    let mut review = step("Revisión 1", "stardome", now() - 9_000, None);
    review.id = format!("{node}:0");
    job.node_mut(&node).unwrap().steps.push(review);
    job.fail(&node, attempt, Problem::Cancelled.into(), now() - 4_000).unwrap();
    job
}

fn secured_job(number: u32, stuck: bool) -> Job {
    let name = if stuck { "Importar facturas" } else { "Exportar facturas" };
    let mut job = job(number, name, "payments-api", DeliveryKind::PullRequest);
    job.secure(Some(2)).unwrap();
    let before: Vec<_> = job.nodes.iter().map(|node| node.spec.clone()).collect();
    for spec in before {
        if spec.kind.is_security() || spec.kind == NodeKind::Gate {
            continue;
        }
        let ms = if matches!(spec.kind, NodeKind::Agent { .. }) { 60_000 } else { 9_000 };
        pass(&mut job, spec.id.as_str(), ms, 21_400, (3, 74, 9), "Hecho.");
    }
    let node = job.security().unwrap().spec.id.clone();
    let start = now() - 90_000;
    let attempt = job.start(&node, start).unwrap();
    let steps = [
        (":0", "Revisión 1", "stardome", 0, 3_000, true),
        ("/1/1", "Corrección 1", "claude", 3_000, 31_000, false),
        (":1", "Comprobación 1", "pnpm check", 34_000, 6_000, false),
        (":2", "Revisión 2", "stardome", 40_000, 3_000, stuck),
        ("/1/2", "Corrección 2", "claude", 43_000, 27_000, false),
        (":3", "Revisión 3", "stardome", 70_000, 3_000, stuck),
    ];
    let shown = if stuck { 6 } else { 4 };
    for (id, tool, detail, from, ms, failed) in steps.into_iter().take(shown) {
        let mut one = step(tool, detail, start + from, Some(ms));
        one.id = format!("{node}{id}");
        one.call.ended.as_mut().unwrap().failed = failed;
        if tool.starts_with("Corrección") {
            one.call.asked = ASKED.into();
            one.spent = Some(Spent { tokens: Some(18_300), cost_usd: Some(0.07) });
        }
        job.node_mut(&node).unwrap().steps.push(one);
    }
    let warning = |level, blocks, name: &str, path: &str, line, text: &str| Warning {
        level,
        blocks,
        name: Some(name.into()),
        path: path.into(),
        line: Some(line),
        text: text.into(),
    };
    let mut findings = vec![warning(
        Level::Low,
        false,
        "Prueba quitada",
        "tests/facturas.test.ts",
        41,
        "Se ha borrado una prueba que comprobaba los permisos.",
    )];
    if stuck {
        let text = "La consulta se monta con texto que llega de fuera.";
        let one =
            warning(Level::High, true, "Consulta insegura", "src/facturas/buscar.ts", 88, text);
        findings.insert(0, one);
    }
    let trouble = stuck.then(|| Problem::StillBlocked { count: 1, fixes: 2 }.into());
    job.node_mut(&node).unwrap().spent =
        Spent { tokens: Some(18_300), cost_usd: Some(if stuck { 0.14 } else { 0.07 }) };
    job.review(&node, attempt, Verdict { trouble, findings, more: 0 }).unwrap();
    let diff = DiffStat { files: 1, added: 6, removed: 2 };
    let summary = "Security fixes by an agent:\n\n1. La clave ya no está en el código.\n";
    job.finish(&node, attempt, COMMIT_A.into(), diff, summary.into(), now() - 12_000).unwrap();
    if !stuck {
        let gate = job.nodes.last().unwrap().spec.id.clone();
        pass(&mut job, gate.as_str(), 200, 0, (4, 80, 11), "Lista para revisar.");
    }
    job
}

fn long_job() -> Job {
    let names: Vec<(String, String)> =
        (0..64).map(|i| (format!("paso-{i}"), format!("Módulo {i}"))).collect();
    let nodes: Vec<_> =
        names.iter().map(|(id, name)| (id.as_str(), name.as_str(), Role::Backend)).collect();
    let mut edges = vec![];
    for block in (0..64).step_by(8) {
        for inner in 1..=5 {
            edges.push((block, block + inner));
            edges.push((block + inner, block + 6));
        }
        edges.push((block + 6, block + 7));
        edges.push((block, block + 7));
        if block > 0 {
            edges.push((block - 1, block));
        }
    }
    let edges: Vec<_> =
        edges.iter().map(|&(a, b)| (names[a].0.as_str(), names[b].0.as_str(), "")).collect();
    let mut job = custom_job(8, "Migrar 64 módulos", &nodes, &edges);
    for (ix, (node, _)) in names[..25].iter().enumerate() {
        let ms = 2_000 + ix as u64 * 700 % 9_000;
        pass(&mut job, node, ms, 900, (1, 9, 2), "Migrado.");
    }
    for (ix, (node, _)) in names[25..28].iter().enumerate() {
        job.start(&id(node), now() - 20_000 - ix as u64 * 9_000).unwrap();
        let node = job.node_mut(&id(node)).unwrap();
        node.steps.push(step("Edit", "src/modulo/mod.rs", now() - 9_000, None));
    }
    job
}

fn pass(
    wf: &mut Job,
    node: &str,
    ms: u64,
    tokens: u64,
    (files, added, removed): (u32, u32, u32),
    summary: &str,
) {
    let ends = |n: &Node| n.past.iter().map(|p| p.ended_at).chain(n.ended_at).max();
    let start = wf.nodes.iter().filter_map(ends).max().unwrap_or(wf.created_at);
    let node = id(node);
    let attempt = wf.start(&node, start).unwrap();
    let n = wf.node_mut(&node).unwrap();
    n.log_lines = 180;
    let agent = matches!(n.spec.kind, NodeKind::Agent { .. });
    if agent {
        n.spent = Spent { tokens: Some(tokens), cost_usd: Some(tokens as f64 * 4e-6) };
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
        call: ToolCall {
            kind: ToolKind::Other,
            tool: tool.into(),
            detail: detail.into(),
            started_at: Some(started_at),
            ended: ms.map(|ms| ToolEnd::new(Some(started_at + ms), false)),
            ..ToolCall::default()
        },
        spent: None,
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

const SCRIPT: &str = "for paquete in api web correo; do\n  cd \"paquetes/$paquete\"\n  \
npm ci --ignore-scripts\n  npm run build -- --modo=produccion\n  cd ../..\ndone\n\
tar czf entrega.tgz paquetes/*/dist\nsha256sum entrega.tgz > entrega.tgz.sha256\n\
curl --fail -T entrega.tgz https://entregas.example.com/web/\nrm -r paquetes/*/dist\n";

fn modes(backend: Backend) -> Vec<ModeSupport> {
    let broken = env::args().any(|a| a == "--sin-jaula");
    let windows = env::args().any(|a| a == "--como-windows");
    let mode = |mode| match (mode, backend) {
        (PermissionMode::Sandbox, _) if windows => {
            ModeSupport::unsupported(mode, Problem::NoIsolation)
        }
        (PermissionMode::Sandbox, Backend::Claude) if shares_session() => {
            ModeSupport::unsupported(mode, Problem::SandboxNeedsAccount { tool: backend })
        }
        (PermissionMode::Sandbox, _) if broken => {
            ModeSupport::unsupported(mode, Problem::SandboxFailed)
        }
        (PermissionMode::Automatic, Backend::Opencode) => {
            ModeSupport::unsupported(mode, Problem::OpencodeNoAutomatic)
        }
        _ => ModeSupport::supported(mode),
    };
    PermissionMode::ALL.map(mode).into()
}

const ANSWER: &str = "Hecho: el token dura ahora 10 minutos.\n\n\
Mira [app.ts](src/app.ts:2), la carpeta [src](src/) y [no existe](src/nada.ts).\n\
- Fuera: [passwd](file:///etc/passwd)\n\
- Web: [la guía](https://example.com/guia)";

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
}\n\
diff --git a/src/auth/legacy.ts b/src/auth/legacy.ts\n\
deleted file mode 100644\n\
index 1b2c3d4..0000000\n\
--- a/src/auth/legacy.ts\n\
+++ /dev/null\n\
@@ -1,2 +0,0 @@\n\
-export const legacy = true;\n\
-export const ttl = 300;\n";

fn id(s: &str) -> NodeId {
    s.try_into().unwrap()
}

fn samples() -> Vec<Attachment> {
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("icons");
    let sample = |name: &str| {
        let path = icons.join(name);
        let bytes = path.metadata().map_or(0, |m| m.len());
        Attachment { name: name.into(), path, bytes }
    };
    vec![
        sample("logo-codex.svg"),
        Attachment { name: "notas.md".into(), ..sample("../Cargo.toml") },
    ]
}

fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap().as_millis() as u64
}
