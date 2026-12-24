use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    future::Future,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail};
use stardust_core::{
    Capacity, DiffStat, Event, EventKind, NodeId, NodeKind, NodeStatus, StepStatus, ToolStep,
    Workflow, WorkflowId, WorkflowSpec, WorkflowStatus,
    protocol::{Command, MAX_LINE_BYTES, MAX_LOG_LINES, Reply, ServerMessage, System},
    ready_nodes,
};
use stardust_runtime::run::{Job as RunJob, RunEvent, RunRequest};
use tokio::{
    sync::mpsc,
    task::spawn_local,
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backend::{Backend, Target},
    config::Config,
    prompt,
    server::{Outbox, Responder, encode},
    store::{Record, Store},
    text::clip,
};

const NOTIFY_DELAY: Duration = Duration::from_millis(100);
/// Los cambios sin importancia (log, consumo, herramientas) se guardan agrupados.
const SOFT_SAVE_DELAY: Duration = Duration::from_secs(2);
/// Solo late si hay clientes suscritos o nodos esperando memoria.
const TICK: Duration = Duration::from_secs(5);
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
/// Lo que tarda en notarse en `MemAvailable` un nodo recién lanzado.
const WARMUP_MS: u64 = 20_000;

const MAX_SPEC_BYTES: usize = 256 * 1024;
const MAX_PROMPT_BYTES: usize = 32 * 1024;
const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_DIRECTIVES: usize = 12;
const MAX_WORKFLOW_DIRECTIVES: usize = 64;
const MAX_ACTIVE_WORKFLOWS: usize = 100;
/// Workflows terminados que se cargan al arrancar; los demás siguen en la base de datos.
const MAX_LOADED_COMPLETED: usize = 100;
const MAX_SUMMARY_BYTES: usize = 16 * 1024;
const MAX_STEPS: usize = 200;
const RECENT_EVENTS: usize = 200;
/// JSON puede sextuplicar el tamaño al escapar controles: así un diff o un log siempre caben.
const MAX_RAW_BYTES: usize = MAX_LINE_BYTES / 7;
const MAX_LOG_LINE_BYTES: usize = 8 * 1024;
const MAX_STATE_BYTES: usize = MAX_LINE_BYTES * 3 / 4;

type Key = (WorkflowId, NodeId);

pub enum Msg {
    Request {
        respond: Responder,
        command: Command,
    },
    /// Resultado de comprobar el repositorio de un `Create`.
    Checked {
        respond: Responder,
        spec: WorkflowSpec,
        result: Result<PathBuf>,
    },
    /// Cabeza de la rama base de la que partirán las raíces del workflow.
    Pinned {
        workflow: WorkflowId,
        result: Result<String>,
    },
    Progress {
        key: Key,
        attempt: u32,
        event: RunEvent,
    },
    Finished {
        key: Key,
        attempt: u32,
        result: Result<Outcome>,
    },
    Merged {
        key: Key,
        respond: Responder,
        result: Result<String>,
    },
}

pub struct Outcome {
    base: String,
    commit: String,
    diff: DiffStat,
    summary: String,
}

struct Job {
    attempt: u32,
    cancel: CancellationToken,
}

/// Único dueño del estado. El trabajo lento va en tareas aparte que responden con [`Msg`].
pub struct Engine<B> {
    config: Config,
    backend: Rc<B>,
    store: Store,
    tx: mpsc::Sender<Msg>,

    records: BTreeMap<WorkflowId, Record>,
    next_workflow: u32,
    next_event: u64,
    recent: VecDeque<Event>,
    running: bool,
    stopping: bool,

    /// Tareas vivas. Tras cancelar, el nodo ya figura como fallido pero su tarea sigue aquí
    /// hasta que muere el último proceso; mientras tanto no se relanza.
    jobs: HashMap<Key, Job>,
    merging: HashSet<WorkflowId>,
    pinning: HashSet<WorkflowId>,

    subscribers: Vec<Outbox>,
    /// Pendiente de avisar y de guardar, respectivamente.
    changed: HashSet<WorkflowId>,
    unsaved: HashSet<WorkflowId>,
    unsaved_events: Vec<Event>,
    /// Hay un cambio de estado: planificar y guardar ya.
    urgent: bool,
    waiting_memory: bool,
    notify_at: Option<Instant>,
    save_at: Option<Instant>,
    tick_at: Option<Instant>,
}

impl<B: Backend> Engine<B> {
    pub fn new(
        config: Config,
        backend: Rc<B>,
        store: Store,
        tx: mpsc::Sender<Msg>,
    ) -> Result<Self> {
        let mut records: BTreeMap<_, _> =
            store.records()?.into_iter().map(|r| (r.workflow.id, r)).collect();
        let next_workflow = records.keys().last().map_or(1, |id| id.0 + 1);
        let recent: VecDeque<_> = store.events(RECENT_EVENTS)?.into();
        let next_event = recent.back().map_or(1, |e| e.seq + 1);
        let running = store.running()?;

        let completed: Vec<_> = records
            .values()
            .filter(|r| r.workflow.status() == WorkflowStatus::Completed)
            .map(|r| r.workflow.id)
            .collect();
        for id in completed.iter().rev().skip(MAX_LOADED_COMPLETED) {
            records.remove(id);
        }

        let mut engine = Self {
            config,
            backend,
            store,
            tx,
            records,
            next_workflow,
            next_event,
            recent,
            running,
            stopping: false,
            jobs: HashMap::new(),
            merging: HashSet::new(),
            pinning: HashSet::new(),
            subscribers: vec![],
            changed: HashSet::new(),
            unsaved: HashSet::new(),
            unsaved_events: vec![],
            urgent: true,
            waiting_memory: false,
            notify_at: None,
            save_at: None,
            tick_at: None,
        };
        let ids: Vec<_> = engine.records.keys().copied().collect();
        for id in ids {
            engine.fail_running(id);
            engine.clean_up(id);
        }
        Ok(engine)
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<Msg>, stop: CancellationToken) {
        while !self.stopping {
            self.settle();
            let wake = [self.notify_at, self.save_at, self.tick_at].into_iter().flatten().min();
            tokio::select! {
                Some(msg) = rx.recv() => self.handle(msg),
                _ = sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {
                    self.on_timer();
                }
                _ = stop.cancelled() => self.stopping = true,
            }
        }
        self.shut_down(rx).await;
    }

    async fn shut_down(mut self, mut rx: mpsc::Receiver<Msg>) {
        for job in self.jobs.values() {
            job.cancel.cancel();
        }
        let ids: Vec<_> = self.records.keys().copied().collect();
        for id in ids {
            self.fail_running(id);
        }
        self.settle();
        let limit = Instant::now() + SHUTDOWN_LIMIT;
        while !self.jobs.is_empty() || !self.merging.is_empty() {
            match timeout_at(limit, rx.recv()).await {
                Ok(Some(msg)) => self.handle(msg),
                _ => {
                    eprintln!("stardustd: quedan tareas sin terminar tras {SHUTDOWN_LIMIT:?}");
                    break;
                }
            }
            self.settle();
        }
        self.save();
        self.notify();
    }

    /// Aplica las consecuencias del último cambio.
    fn settle(&mut self) {
        if std::mem::take(&mut self.urgent) {
            self.schedule();
            // `schedule` solo crea tareas; no corren hasta que el motor cede, ya guardado.
            self.urgent = false;
            self.save();
        }
        let beat = self.waiting_memory || !self.subscribers.is_empty();
        self.tick_at = beat.then(|| self.tick_at.unwrap_or_else(|| Instant::now() + TICK));
    }

    fn on_timer(&mut self) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.tick_at) {
            self.tick_at = None;
            self.subscribers.retain(Outbox::is_open);
            self.urgent |= self.waiting_memory;
            self.notify_at.get_or_insert(now);
        }
        if due(self.save_at) {
            self.save();
        }
        if due(self.notify_at) {
            self.notify();
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Request { respond, command } => self.request(respond, command),
            Msg::Checked { respond, mut spec, result } => {
                let created = result.map_err(|e| format!("{e:#}")).and_then(|repo| {
                    spec.repo = repo;
                    self.create(spec).map_err(|e| format!("{e:#}"))
                });
                respond.send(created.map(|workflow| Reply::Created { workflow }));
            }
            Msg::Pinned { workflow, result } => self.pinned(workflow, result),
            Msg::Progress { key, attempt, event } => self.progress(&key, attempt, event),
            Msg::Finished { key, attempt, result } => self.finished(key, attempt, result),
            Msg::Merged { key, respond, result } => self.merged(key, respond, result),
        }
    }

    // --- Órdenes ---

    fn request(&mut self, respond: Responder, command: Command) {
        if self.stopping {
            return respond.send(Err("el daemon se está apagando".into()));
        }
        // Las órdenes que esperan a git se quedan con `respond`; el resto contesta aquí.
        let done = match command {
            Command::Subscribe => {
                let state = self.state();
                if let Some(outbox) = respond.outbox()
                    && !self.subscribers.iter().any(|s| s.same(outbox))
                {
                    self.subscribers.push(outbox.clone());
                }
                return respond.send(Ok(state));
            }
            Command::Create { spec } => return self.check(respond, spec),
            Command::Approve { workflow, node, commit } => {
                return self.approve(respond, workflow, node, &commit);
            }
            Command::ReadLog { workflow, node, start, count } => {
                return self.read_log(respond, workflow, node, start, count);
            }
            Command::ReadDiff { workflow, node } => return self.read_diff(respond, workflow, node),
            Command::Reject { workflow, node, reason } => self.reject(workflow, node, reason),
            Command::Retry { workflow, node } => self.retry(workflow, node),
            Command::Cancel { workflow } => self.cancel(workflow),
            Command::Directive { workflow, node, text } => self.directive(workflow, node, text),
            Command::SetRunning { running } => {
                if self.running != running {
                    self.running = running;
                    let text = if running { "ejecución reanudada" } else { "ejecución en pausa" };
                    self.event(None, None, EventKind::System, text);
                    self.urgent = true;
                }
                Ok(())
            }
            Command::Shutdown => {
                self.stopping = true;
                Ok(())
            }
        };
        respond.send(done.map(|()| Reply::Done).map_err(|e| format!("{e:#}")));
    }

    fn check(&self, respond: Responder, spec: WorkflowSpec) {
        if let Err(e) = check_limits(&spec) {
            return respond.send(Err(format!("{e:#}")));
        }
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let target = Target { repo: spec.repo.clone(), base: spec.base_branch.clone() };
            let result = guard(async move {
                let repo =
                    target.repo.canonicalize().context("no se puede abrir el repositorio")?;
                backend.head(&Target { repo: repo.clone(), ..target }).await?;
                Ok(repo)
            });
            let result = result.await;
            let _ = tx.send(Msg::Checked { respond, spec, result }).await;
        });
    }

    fn create(&mut self, spec: WorkflowSpec) -> Result<WorkflowId> {
        let active = |r: &&Record| r.workflow.status() != WorkflowStatus::Completed;
        if self.records.values().filter(active).count() >= MAX_ACTIVE_WORKFLOWS {
            bail!("hay demasiados workflows sin terminar");
        }
        // Si se perdió la base de datos, no reutiliza el número (ni la rama) de otro workflow.
        while self.worktrees(WorkflowId(self.next_workflow)).exists() {
            self.next_workflow += 1;
        }
        let id = WorkflowId(self.next_workflow);
        let workflow = Workflow::new(id, spec, now_ms())?;
        self.next_workflow += 1;
        let name = workflow.spec.name.clone();
        self.records.insert(id, Record { workflow, base: None, node_bases: BTreeMap::new() });
        self.event(Some(id), None, EventKind::Spawn, &format!("workflow creado: {name}"));
        self.touch(id);
        Ok(id)
    }

    fn approve(&mut self, respond: Responder, id: WorkflowId, node: NodeId, seen: &str) {
        match self.try_approve(id, &node, seen) {
            Err(e) => respond.send(Err(format!("{e:#}"))),
            Ok(None) => respond.send(Ok(Reply::Done)),
            Ok(Some((target, message))) => {
                self.merging.insert(id);
                let (backend, tx) = (self.backend.clone(), self.tx.clone());
                let commit = seen.to_owned();
                spawn_local(async move {
                    let result =
                        guard(async move { backend.merge(&target, &commit, &message).await }).await;
                    let _ = tx.send(Msg::Merged { key: (id, node), respond, result }).await;
                });
            }
        }
    }

    /// Devuelve lo necesario para fusionar, o `None` si bastaba con registrar la aprobación.
    fn try_approve(
        &mut self,
        id: WorkflowId,
        node: &NodeId,
        seen: &str,
    ) -> Result<Option<(Target, String)>> {
        self.ensure_not_merging(id)?;
        let wf = &mut self.record(id)?.workflow;
        let gate = wf.node(node)?;
        if gate.status != NodeStatus::Checkpoint {
            bail!("{node} no está esperando aprobación");
        }
        if gate.commit.as_deref() != Some(seen) {
            bail!("el contenido de {node} ha cambiado desde que lo revisaste; vuelve a revisarlo");
        }
        if wf.merges_on_approve(node) {
            let message = format!("Merge {id}: {}", wf.spec.name);
            return Ok(Some((target(wf), message)));
        }
        wf.approve(node, now_ms())?;
        self.event(Some(id), Some(node), EventKind::Gate, "aprobado");
        self.touch(id);
        Ok(None)
    }

    fn merged(&mut self, (id, node): Key, respond: Responder, result: Result<String>) {
        self.merging.remove(&id);
        let result = result.and_then(|commit| {
            self.record(id)?.workflow.approve(&node, now_ms())?;
            Ok(commit)
        });
        match result {
            Ok(commit) => {
                self.event(Some(id), Some(&node), EventKind::Merged, &format!("fusión {commit}"));
                self.touch(id);
                self.clean_up(id);
                respond.send(Ok(Reply::Done));
            }
            Err(e) => {
                let text = clip(&format!("no se pudo fusionar: {e:#}"), MAX_TEXT_BYTES);
                self.event(Some(id), Some(&node), EventKind::Fault, &text);
                self.touch(id);
                respond.send(Err(text));
            }
        }
    }

    fn reject(&mut self, id: WorkflowId, node: NodeId, reason: String) -> Result<()> {
        check_text(&reason)?;
        self.ensure_not_merging(id)?;
        self.record(id)?.workflow.reject(&node, reason.clone(), now_ms())?;
        self.event(Some(id), Some(&node), EventKind::Gate, &format!("rechazado: {reason}"));
        self.touch(id);
        Ok(())
    }

    fn retry(&mut self, id: WorkflowId, node: NodeId) -> Result<()> {
        self.ensure_not_merging(id)?;
        let record = self.record(id)?;
        // El motivo del rechazo se borra al reintentar: antes pasa a ser una instrucción. Un
        // gate fallido que conserva su commit lo rechazó una persona; si no, falló al prepararse.
        let rejections: Vec<_> = record
            .workflow
            .nodes
            .iter()
            .filter(|n| n.spec.kind == NodeKind::Gate && n.status == NodeStatus::Failed)
            .filter(|n| n.commit.is_some())
            .filter_map(|n| Some((n.spec.id.clone(), n.error.clone()?)))
            .collect();
        let affected = record.workflow.retry(&node)?;
        let target = record.workflow.node_mut(&node)?;
        if matches!(target.spec.kind, NodeKind::Agent { .. }) {
            for (_, reason) in rejections.into_iter().filter(|(gate, _)| affected.contains(gate)) {
                target.directives.push(format!("La revisión anterior se rechazó: {reason}"));
            }
            let excess = target.directives.len().saturating_sub(MAX_DIRECTIVES);
            target.directives.drain(..excess);
        }
        for n in &affected {
            record.node_bases.remove(n);
        }
        // Sin resultados que dependan de ella, la base se vuelve a tomar de la rama.
        let untouched = |n: &stardust_core::Node| {
            matches!(n.status, NodeStatus::Queued | NodeStatus::Failed) && n.commit.is_none()
        };
        if record.workflow.nodes.iter().all(untouched) {
            record.base = None;
        }
        self.event(Some(id), Some(&node), EventKind::Retry, "de nuevo en cola");
        self.touch(id);
        Ok(())
    }

    fn cancel(&mut self, id: WorkflowId) -> Result<()> {
        self.ensure_not_merging(id)?;
        let wf = &mut self.record(id)?.workflow;
        // Lo que está listo pero sin hueco también se para; si no, arrancaría a continuación.
        let ready: Vec<_> =
            wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
        for node in &ready {
            wf.start(node, now_ms())?;
        }
        let running: Vec<_> = wf
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Running)
            .map(|n| (n.spec.id.clone(), n.attempt))
            .collect();
        if running.is_empty() {
            bail!("no hay nada en marcha en {id}");
        }
        for (node, attempt) in running {
            self.record(id)?.workflow.fail(&node, attempt, "cancelado".into(), now_ms())?;
            self.event(Some(id), Some(&node), EventKind::Cancelled, "cancelado");
            if let Some(job) = self.jobs.get(&(id, node)) {
                job.cancel.cancel();
            }
        }
        self.touch(id);
        Ok(())
    }

    fn directive(&mut self, id: WorkflowId, node: NodeId, text: String) -> Result<()> {
        check_text(&text)?;
        let wf = &mut self.record(id)?.workflow;
        if wf.nodes.iter().map(|n| n.directives.len()).sum::<usize>() >= MAX_WORKFLOW_DIRECTIVES {
            bail!("el workflow ya tiene demasiadas instrucciones");
        }
        let target = wf.node_mut(&node)?;
        if !matches!(target.spec.kind, NodeKind::Agent { .. }) {
            bail!("{node} no es un agente");
        }
        if target.directives.len() >= MAX_DIRECTIVES {
            bail!("{node} ya tiene {MAX_DIRECTIVES} instrucciones");
        }
        target.directives.push(text.clone());
        self.event(Some(id), Some(&node), EventKind::Directive, &text);
        self.touch(id);
        Ok(())
    }

    fn read_log(
        &mut self,
        respond: Responder,
        id: WorkflowId,
        node: NodeId,
        start: u64,
        count: u32,
    ) {
        let found = self
            .record(id)
            .and_then(|r| Ok(r.workflow.node(&node).map(|n| (n.attempt, n.log_lines))?));
        let (attempt, total) = match found {
            Ok(found) => found,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        if start >= total {
            return respond.send(Ok(Reply::Log { start, total, lines: vec![] }));
        }
        let path = self.log_path(id, &node, attempt);
        let backend = self.backend.clone();
        spawn_local(async move {
            let lines = backend.read_log(&path, start, count.min(MAX_LOG_LINES)).await;
            respond.send(
                lines
                    .map(|lines| Reply::Log { start, total, lines: fit_lines(lines) })
                    .map_err(|e| format!("{e:#}")),
            );
        });
    }

    fn read_diff(&mut self, respond: Responder, id: WorkflowId, node: NodeId) {
        let range = self.record(id).and_then(|r| {
            let n = r.workflow.node(&node)?;
            let base = if n.spec.kind == NodeKind::Gate {
                r.base.clone()
            } else {
                r.node_bases.get(&node).cloned()
            };
            let (base, commit) =
                base.zip(n.commit.clone()).context("el nodo aún no tiene resultado")?;
            Ok((target(&r.workflow), base, commit))
        });
        let (target, base, commit) = match range {
            Ok(range) => range,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        let backend = self.backend.clone();
        spawn_local(async move {
            let diff = backend.diff(&target, &base, &commit, MAX_RAW_BYTES).await;
            respond.send(
                diff.map(|(text, cut)| {
                    // `from_utf8_lossy` en el runtime puede alargar el texto por encima del tope.
                    let end = text.floor_char_boundary(MAX_RAW_BYTES);
                    Reply::Diff { text: text[..end].to_owned(), truncated: cut || end < text.len() }
                })
                .map_err(|e| format!("{e:#}")),
            );
        });
    }

    // --- Ejecución ---

    fn schedule(&mut self) {
        self.waiting_memory = false;
        if !self.running || self.stopping {
            return;
        }
        let now = now_ms();
        let (mut warming, mut active) = (0, 0);
        for n in self.records.values().flat_map(|r| &r.workflow.nodes) {
            if n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate {
                active += 1;
                warming += u64::from(n.started_at.is_some_and(|at| at + WARMUP_MS > now));
            }
        }
        let dying =
            self.jobs.iter().filter(|(key, job)| !self.is_current(key, job.attempt)).count();
        let max_running = self.config.max_running.saturating_sub(dying);
        let per_node_mb = self.config.per_node_mb;
        let capacity = Capacity {
            max_running,
            available_mb: self.backend.memory().available_mb.saturating_sub(warming * per_node_mb),
            reserve_mb: self.config.reserve_mb,
            per_node_mb,
        };
        for key in ready_nodes(self.records.values().map(|r| &r.workflow), capacity) {
            if self.jobs.contains_key(&key) {
                continue;
            }
            if self.records[&key.0].base.is_none() {
                self.pin(key.0);
                continue;
            }
            active += usize::from(self.launch(key));
        }
        let waiting = |r: &Record| {
            let wf = &r.workflow;
            wf.nodes.iter().any(|n| n.spec.kind != NodeKind::Gate && wf.is_ready(&n.spec.id))
        };
        self.waiting_memory = active < max_running && self.records.values().any(waiting);
    }

    fn is_current(&self, (id, node): &Key, attempt: u32) -> bool {
        self.records
            .get(id)
            .and_then(|r| r.workflow.node(node).ok())
            .is_some_and(|n| n.attempt == attempt && n.status == NodeStatus::Running)
    }

    /// Todas las raíces parten del mismo commit; se resuelve al lanzar la primera.
    fn pin(&mut self, id: WorkflowId) {
        if !self.pinning.insert(id) {
            return;
        }
        let target = target(&self.records[&id].workflow);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let result = guard(async move { backend.head(&target).await }).await;
            let _ = tx.send(Msg::Pinned { workflow: id, result }).await;
        });
    }

    fn pinned(&mut self, id: WorkflowId, result: Result<String>) {
        self.pinning.remove(&id);
        let Ok(record) = self.record(id) else { return };
        let wf = &mut record.workflow;
        match result {
            Ok(head) => record.base = Some(head),
            Err(e) => {
                let error = clip(&format!("{e:#}"), MAX_TEXT_BYTES);
                let ready: Vec<_> =
                    wf.nodes.iter().map(|n| n.spec.id.clone()).filter(|n| wf.is_ready(n)).collect();
                for node in ready {
                    let now = now_ms();
                    if let Ok(attempt) = wf.start(&node, now) {
                        let _ = wf.fail(&node, attempt, error.clone(), now);
                    }
                }
                self.event(Some(id), None, EventKind::Fault, &error);
            }
        }
        self.touch(id);
    }

    /// Devuelve si el nodo ocupa hueco.
    fn launch(&mut self, key: Key) -> bool {
        let (id, node) = &key;
        let record = self.records.get_mut(id).expect("ready_nodes solo da workflows existentes");
        let wf = &mut record.workflow;
        let Ok(attempt) = wf.start(node, now_ms()) else { return false };
        let n = wf.node(node).expect("acaba de iniciarse");
        let run = match &n.spec.kind {
            NodeKind::Agent { prompt, model } => {
                Some(RunJob::Agent { prompt: prompt::build(wf, n, prompt), model: model.clone() })
            }
            NodeKind::Command { run } => Some(RunJob::Command { run: run.clone() }),
            NodeKind::Gate => None,
        };
        let is_gate = run.is_none();
        let base = record.base.clone().expect("la base se fija antes de lanzar");
        let mut parents: Vec<_> = wf.upstream(node).filter_map(|n| n.commit.clone()).collect();
        if parents.is_empty() {
            parents.push(base.clone());
        }
        let message = format!("{id} {node}: {}", n.spec.name);
        let target = target(wf);
        let path = self.worktrees(*id).join(node.as_str());
        let task = Task {
            branch: branch(*id, node),
            parents,
            base,
            message,
            request: run.map(|job| RunRequest {
                name: format!("wf{}-{node}-{attempt}", id.0),
                job,
                worktree: path.clone(),
                repo: target.repo.clone(),
                log_path: self.log_path(*id, node, attempt),
                limits: self.config.limits,
            }),
            path,
            target,
        };
        let what = if is_gate { "preparando la revisión" } else { "iniciado" };
        self.event(Some(*id), Some(node), EventKind::Started, &format!("{what} ({attempt})"));
        self.touch(*id);

        let cancel = CancellationToken::new();
        self.jobs.insert(key.clone(), Job { attempt, cancel: cancel.clone() });
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let progress = (key.clone(), tx.clone());
            let result = guard(execute(backend, task, attempt, progress, cancel)).await;
            let _ = tx.send(Msg::Finished { key, attempt, result }).await;
        });
        !is_gate
    }

    fn progress(&mut self, key: &Key, attempt: u32, event: RunEvent) {
        let now = now_ms();
        let Ok(record) = self.record(key.0) else { return };
        // Un intento cancelado puede seguir emitiendo hasta que muere.
        let Ok(node) = record.workflow.running_mut(&key.1, attempt) else { return };
        let mut message = None;
        match event {
            RunEvent::StepStarted { id, tool, detail } => {
                let (tool, detail) = (clip(&tool, 64), clip(&detail, 200));
                message = Some(format!("{tool}: {detail}"));
                if node.steps.len() >= MAX_STEPS {
                    node.steps.remove(0);
                }
                node.steps.push(ToolStep {
                    id: clip(&id, 100),
                    tool,
                    detail,
                    status: StepStatus::Running,
                    started_at: now,
                    ended_at: None,
                });
            }
            RunEvent::StepEnded { id, status } => {
                let id = clip(&id, 100);
                if let Some(step) = node.steps.iter_mut().rev().find(|s| s.id == id) {
                    step.status = status;
                    step.ended_at = Some(now);
                }
            }
            RunEvent::Usage { tokens, cost_usd } => {
                node.tokens = tokens;
                // JSON no admite NaN ni infinito: harían ilegible la instantánea.
                node.cost_usd = if cost_usd.is_finite() { cost_usd } else { 0. };
            }
            RunEvent::LogLines(lines) => node.log_lines = lines,
        }
        if let Some(message) = message {
            self.event(Some(key.0), Some(&key.1), EventKind::Tool, &message);
        }
        self.touch_softly(key.0);
    }

    fn finished(&mut self, key: Key, attempt: u32, result: Result<Outcome>) {
        self.jobs.remove(&key);
        // Aunque el resultado se descarte, ha quedado un hueco libre.
        self.urgent = true;
        if !self.is_current(&key, attempt) {
            return;
        }
        let (id, node) = key;
        let now = now_ms();
        let Ok(record) = self.record(id) else { return };
        let wf = &mut record.workflow;
        let (kind, text) = match result {
            Ok(out) => {
                let summary = clip(&out.summary, MAX_SUMMARY_BYTES);
                let _ = wf.finish(&node, attempt, out.commit, out.diff, summary, now);
                record.node_bases.insert(node.clone(), out.base);
                if wf.node(&node).is_ok_and(|n| n.status == NodeStatus::Checkpoint) {
                    (EventKind::Gate, "esperando aprobación".to_owned())
                } else {
                    (EventKind::Handoff, "terminado".to_owned())
                }
            }
            Err(e) => {
                let error = clip(&format!("{e:#}"), MAX_TEXT_BYTES);
                let _ = wf.fail(&node, attempt, error.clone(), now);
                (EventKind::Fault, error)
            }
        };
        self.event(Some(id), Some(&node), kind, &text);
        self.touch(id);
    }

    fn fail_running(&mut self, id: WorkflowId) {
        let Ok(record) = self.record(id) else { return };
        let lost = record.workflow.recover(now_ms());
        for node in &lost {
            self.event(Some(id), Some(node), EventKind::Fault, "interrumpido por el daemon");
        }
        if !lost.is_empty() {
            self.touch(id);
        }
    }

    /// Tras fusionar, elimina los worktrees cuyo trabajo ya está en la rama base: los gates de
    /// salida y sus antecesores. Las ramas laterales sin fusionar se conservan.
    fn clean_up(&self, id: WorkflowId) {
        let wf = &self.records[&id].workflow;
        if wf.status() != WorkflowStatus::Completed || !self.worktrees(id).exists() {
            return;
        }
        let mut merged: Vec<&NodeId> =
            wf.nodes.iter().map(|n| &n.spec.id).filter(|n| wf.merges_on_approve(n)).collect();
        let mut next = 0;
        while next < merged.len() {
            for n in wf.upstream(merged[next]) {
                if !merged.contains(&&n.spec.id) {
                    merged.push(&n.spec.id);
                }
            }
            next += 1;
        }
        let root = self.worktrees(id);
        let doomed: Vec<_> = merged
            .into_iter()
            .map(|n| (root.join(n.as_str()), branch(id, n)))
            .filter(|(path, _)| path.exists())
            .collect();
        let (backend, target) = (self.backend.clone(), target(wf));
        spawn_local(async move {
            for (path, branch) in doomed {
                if let Err(e) = backend.remove(&target, &path, &branch).await {
                    eprintln!("stardustd: no se pudo eliminar {}: {e:#}", path.display());
                }
            }
            // Falla, a propósito, si queda algo dentro.
            let _ = std::fs::remove_dir(root);
        });
    }

    // --- Estado, avisos y persistencia ---

    fn record(&mut self, id: WorkflowId) -> Result<&mut Record> {
        self.records.get_mut(&id).ok_or_else(|| anyhow!("no existe {id}"))
    }

    fn ensure_not_merging(&self, id: WorkflowId) -> Result<()> {
        if self.merging.contains(&id) {
            bail!("ya hay una fusión de {id} en curso");
        }
        Ok(())
    }

    fn worktrees(&self, id: WorkflowId) -> PathBuf {
        self.config.data_dir.join("worktrees").join(format!("wf-{}", id.0))
    }

    fn log_path(&self, id: WorkflowId, node: &NodeId, attempt: u32) -> PathBuf {
        self.config.data_dir.join("logs").join(format!("wf{}-{node}-{attempt}.log", id.0))
    }

    fn touch(&mut self, id: WorkflowId) {
        self.touch_softly(id);
        self.urgent = true;
    }

    fn touch_softly(&mut self, id: WorkflowId) {
        self.changed.insert(id);
        self.unsaved.insert(id);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn event(&mut self, wf: Option<WorkflowId>, node: Option<&NodeId>, kind: EventKind, msg: &str) {
        let event = Event {
            seq: self.next_event,
            at: now_ms(),
            workflow: wf,
            node: node.cloned(),
            kind,
            message: clip(msg, 500),
        };
        self.next_event += 1;
        self.broadcast(|| ServerMessage::Event { event: event.clone() });
        if self.recent.len() >= RECENT_EVENTS {
            self.recent.pop_front();
        }
        self.recent.push_back(event.clone());
        self.unsaved_events.push(event);
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn broadcast(&mut self, message: impl FnOnce() -> ServerMessage) {
        if !self.subscribers.is_empty() {
            let line: Arc<str> = encode(&message());
            self.subscribers.retain(|s| s.send_line(&line));
        }
    }

    fn notify(&mut self) {
        self.notify_at = None;
        let mut changed: Vec<_> = self.changed.drain().collect();
        if self.subscribers.is_empty() {
            return;
        }
        changed.sort_unstable();
        for id in changed {
            let workflow = fit(&self.records[&id].workflow).0;
            self.broadcast(|| ServerMessage::Workflow { workflow });
        }
        let system = self.system();
        self.broadcast(|| ServerMessage::System { system });
    }

    /// Si falla (disco lleno, por ejemplo), lo pendiente se conserva y se reintenta.
    fn save(&mut self) {
        self.save_at = None;
        // Todo cambio persistente toca un workflow o genera un evento.
        if self.unsaved.is_empty() && self.unsaved_events.is_empty() {
            return;
        }
        let records = self.unsaved.iter().filter_map(|id| self.records.get(id));
        match self.store.save(records, &self.unsaved_events, self.running) {
            Ok(()) => {
                self.unsaved.clear();
                self.unsaved_events.clear();
            }
            Err(e) => {
                eprintln!("stardustd: no se pudo guardar el estado: {e:#}");
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }

    fn system(&self) -> System {
        let memory = self.backend.memory();
        let running_nodes = self
            .records
            .values()
            .flat_map(|r| &r.workflow.nodes)
            .filter(|n| n.status == NodeStatus::Running && n.spec.kind != NodeKind::Gate)
            .count();
        System {
            running: self.running,
            running_nodes: running_nodes as u32,
            max_running: self.config.max_running as u32,
            available_mb: memory.available_mb,
            total_mb: memory.total_mb,
        }
    }

    /// Estado inicial de un cliente. Si no cabe en una línea, se omiten los workflows
    /// terminados más antiguos y, en último caso, los activos más antiguos.
    fn state(&self) -> Reply {
        let events: Vec<_> = self.recent.iter().cloned().collect();
        let mut order: Vec<_> = self.records.values().map(|r| &r.workflow).collect();
        order.sort_by_key(|w| (w.status() == WorkflowStatus::Completed, std::cmp::Reverse(w.id)));
        let mut left = MAX_STATE_BYTES.saturating_sub(json_len(&events));
        let mut workflows = vec![];
        for wf in order {
            let (wf, len) = fit(wf);
            if len > left {
                break;
            }
            left -= len;
            workflows.push(wf);
        }
        workflows.sort_by_key(|w| w.id);
        Reply::State { workflows, events, system: self.system() }
    }
}

struct Task {
    target: Target,
    path: PathBuf,
    branch: String,
    parents: Vec<String>,
    /// Base del workflow, para el resumen del diff de un gate.
    base: String,
    message: String,
    /// `None` en un gate: solo se integran los predecesores.
    request: Option<RunRequest>,
}

async fn execute<B: Backend>(
    backend: Rc<B>,
    task: Task,
    attempt: u32,
    (key, tx): (Key, mpsc::Sender<Msg>),
    cancel: CancellationToken,
) -> Result<Outcome> {
    let Task { target, path, branch, parents, base, message, request } = task;
    let ensure_active = || if cancel.is_cancelled() { bail!("cancelado") } else { Ok(()) };
    ensure_active()?;
    let worktree = backend.prepare(&target, &path, &branch, &parents).await?;
    let Some(request) = request else {
        let commit = worktree.base;
        let diff = backend.diff_stat(&target, &base, &commit).await?;
        return Ok(Outcome { base, commit, diff, summary: String::new() });
    };
    ensure_active()?;
    let (events, mut received) = mpsc::channel(64);
    let forward = async {
        while let Some(event) = received.recv().await {
            let _ = tx.send(Msg::Progress { key: key.clone(), attempt, event }).await;
        }
    };
    let (summary, ()) = tokio::join!(backend.run(request, events, cancel.clone()), forward);
    let summary = summary?;
    ensure_active()?;
    let done = backend.commit(&target, &worktree, &message).await?;
    Ok(Outcome { base: worktree.base, commit: done.commit, diff: done.diff, summary })
}

/// Convierte un pánico en error: si no, el nodo quedaría en marcha para siempre.
async fn guard<T: 'static>(work: impl Future<Output = Result<T>> + 'static) -> Result<T> {
    spawn_local(work).await.unwrap_or_else(|e| Err(anyhow!("fallo interno: {e}")))
}

fn target(wf: &Workflow) -> Target {
    Target { repo: wf.spec.repo.clone(), base: wf.spec.base_branch.clone() }
}

fn branch(id: WorkflowId, node: &NodeId) -> String {
    format!("stardust/wf-{}/{node}", id.0)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        bail!("el texto debe tener entre 1 y {MAX_TEXT_BYTES} bytes");
    }
    Ok(())
}

fn check_limits(spec: &WorkflowSpec) -> Result<()> {
    spec.validate()?;
    for node in &spec.nodes {
        let (text, model) = match &node.kind {
            NodeKind::Agent { prompt, model } => (prompt, model.as_deref()),
            NodeKind::Command { run } => (run, None),
            NodeKind::Gate => continue,
        };
        if text.len() > MAX_PROMPT_BYTES || text.contains('\0') {
            bail!("el texto de {} supera {MAX_PROMPT_BYTES} bytes o no es válido", node.id);
        }
        // Acaba como argumento de `claude`: no puede parecer una opción.
        let safe = |m: &str| {
            (1..=100).contains(&m.len())
                && !m.starts_with('-')
                && m.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:@/[]".contains(&b))
        };
        if !model.is_none_or(safe) {
            bail!("modelo no válido en {}", node.id);
        }
    }
    if json_len(spec) > MAX_SPEC_BYTES {
        bail!("el workflow supera {MAX_SPEC_BYTES} bytes");
    }
    Ok(())
}

fn json_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

/// Copia que cabe en una línea del protocolo, con su tamaño. Solo un workflow enorme pierde
/// detalle: primero las llamadas a herramientas y luego el final de los textos.
fn fit(wf: &Workflow) -> (Workflow, usize) {
    let mut copy = wf.clone();
    let mut len = json_len(&copy);
    if len > MAX_STATE_BYTES / 2 {
        copy.nodes.iter_mut().for_each(|n| n.steps.clear());
        len = json_len(&copy);
    }
    if len > MAX_STATE_BYTES / 2 {
        for n in &mut copy.nodes {
            n.summary = clip(&n.summary, 500);
            n.error = n.error.as_deref().map(|e| clip(e, 500));
        }
        len = json_len(&copy);
    }
    (copy, len)
}

/// Si no caben todas, devuelve menos: el cliente sigue pidiendo desde `start + lines.len()`.
fn fit_lines(lines: Vec<String>) -> Vec<String> {
    let mut left = MAX_RAW_BYTES;
    lines
        .into_iter()
        .map(|l| clip(&l, MAX_LOG_LINE_BYTES))
        .take_while(|l| {
            let fits = l.len() <= left;
            left = left.saturating_sub(l.len());
            fits
        })
        .collect()
}
