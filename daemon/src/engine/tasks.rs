use std::net::{Ipv4Addr, TcpListener};

use anyhow::ensure;
use stardust_core::{
    ProjectTask, SessionId, TaskKind, TaskStatus, Worktree, WorktreeError, WorktreeId,
};
use stardust_runtime::{
    run::Limits,
    task::{Output, TaskRequest},
};

use super::{sessions::shown, *};

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 1024 * 1024;
const NO_LIMIT_SECS: u64 = 365 * 24 * 60 * 60;
const PORT_TRIES: usize = 20;

pub enum TaskMsg {
    Output { session: SessionId, kind: TaskKind, run: u32, output: Output },
    Ended { session: SessionId, kind: TaskKind, run: u32, result: Result<Option<i32>> },
}

#[derive(Default)]
struct Tail {
    first: u64,
    bytes: usize,
    lines: VecDeque<String>,
}

impl Tail {
    fn next(&self) -> u64 {
        self.first + self.lines.len() as u64
    }

    fn push(&mut self, Output { skipped, lines }: Output) {
        if skipped > 0 {
            *self = Self { first: self.next() + skipped, ..Self::default() };
        }
        for line in lines {
            self.bytes += line.len();
            self.lines.push_back(line);
            while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
                let Some(old) = self.lines.pop_front() else { break };
                self.bytes -= old.len();
                self.first += 1;
            }
        }
    }

    fn read(&self, start: u64) -> (u64, Vec<String>) {
        let start = start.clamp(self.first, self.next());
        let lines = self.lines.iter().skip((start - self.first) as usize);
        (start, lines.take(MAX_LOG_LINES as usize).cloned().collect())
    }
}

struct Entry {
    task: ProjectTask,
    worktree: WorktreeId,
    cancel: CancellationToken,
    tail: Tail,
}

#[derive(Default)]
pub struct Tasks {
    all: BTreeMap<(SessionId, TaskKind), Entry>,
    next: u32,
}

impl Tasks {
    pub fn list(&self) -> Vec<ProjectTask> {
        self.all.values().map(|entry| entry.task.clone()).collect()
    }

    pub fn busy(&self) -> bool {
        self.all.values().any(|entry| entry.task.alive())
    }

    pub fn cancel_all(&self) {
        self.all.values().for_each(|entry| entry.cancel.cancel());
    }

    pub fn waits(&self, session: SessionId) -> bool {
        self.all.get(&(session, TaskKind::Setup)).is_some_and(|entry| entry.task.waits)
    }

    fn started_in(&self, wanted: impl Fn(&Entry) -> bool) -> Vec<SessionId> {
        let alive = |e: &&Entry| e.task.kind == TaskKind::Start && e.task.alive() && wanted(e);
        self.all.values().filter(alive).map(|e| e.task.session).collect()
    }
}

fn free_port(wanted: Option<u16>, taken: &[u16]) -> Result<u16> {
    let open = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?.local_addr().ok();
    let candidates = wanted.into_iter().chain([0; PORT_TRIES]);
    let mut free = candidates.filter_map(|port| Some(open(port)?.port()));
    free.find(|port| !taken.contains(port)).because(Problem::NoFreePort)
}

impl<B: Backend> Engine<B> {
    pub(super) fn command_of(&self, repo: &Path, kind: TaskKind) -> Option<String> {
        let project = self.projects.values().find(|project| project.owns(repo))?;
        let command = match kind {
            TaskKind::Setup => &project.defaults.setup,
            TaskKind::Start => &project.defaults.start,
        };
        Some(command.clone()).filter(|command| !command.trim().is_empty())
    }

    pub(super) fn approved(&self, repo: &Path, kind: TaskKind, seen: &str) -> Result<()> {
        let current = self.command_of(repo, kind);
        ensure!(current.as_deref() == Some(seen), Problem::CommandChanged);
        Ok(())
    }

    pub(super) fn new_task(
        &mut self,
        (session, kind): (SessionId, TaskKind),
        command: String,
        worktree: &Worktree,
        (port, cancel): (Option<u16>, CancellationToken),
    ) -> (u32, TaskRequest) {
        self.tasks.next += 1;
        let run = self.tasks.next;
        let now = now_ms();
        let mut task = ProjectTask::new(session, kind, run, command.clone(), now);
        task.port = port;
        let entry = Entry { task, worktree: worktree.id, cancel, tail: Tail::default() };
        self.tasks.all.insert((session, kind), entry);
        self.task_changed(session, kind);
        let limits = match kind {
            TaskKind::Setup => self.config.limits,
            TaskKind::Start => Limits { timeout_secs: NO_LIMIT_SECS, ..self.config.limits },
        };
        let session_override = self.sessions.record(session).and_then(|r| r.mode_override);
        let mode = self.permission_mode_of(session_override, &worktree.repo);
        let request = TaskRequest {
            name: format!("tarea{}-{run}-{now}", session.0),
            command,
            mode,
            repo: worktree.repo.clone(),
            worktree: worktree.path.clone(),
            trees: self.trees_of(worktree),
            port,
            limits,
        };
        (run, request)
    }

    fn task_changed(&mut self, session: SessionId, kind: TaskKind) {
        let Some(entry) = self.tasks.all.get(&(session, kind)) else { return };
        let task = entry.task.clone();
        self.broadcast(|| ServerMessage::Task { task });
    }

    pub(super) fn start_task(
        &mut self,
        session: SessionId,
        kind: TaskKind,
        command: String,
    ) -> Result<()> {
        let record = &self.chat(session)?.record;
        let (id, archived) = (record.worktree(), record.run.archived());
        self.find_folder(id);
        let worktree = self.worktree(id)?.clone();
        self.approved(&worktree.repo, kind, &command)?;
        if kind == TaskKind::Setup {
            return self.prepare_again(session, command, &worktree);
        }
        ensure!(!archived && worktree.ready, WorktreeError::NoFolder);
        worktree.can_enter()?;
        let known = self.tasks.all.get(&(session, kind));
        ensure!(known.is_none_or(|entry| !entry.task.alive()), Problem::AlreadyStarted);
        let session_override = self.sessions.record(session).and_then(|r| r.mode_override);
        let mode = self.permission_mode_of(session_override, &worktree.repo);
        self.room_for_agent(mode.uses_sandbox())?;
        let taken: Vec<_> = self.tasks.all.values().filter(|entry| entry.task.alive()).collect();
        let taken: Vec<_> = taken.iter().filter_map(|entry| entry.task.port).collect();
        let port = free_port(known.and_then(|entry| entry.task.port), &taken)?;
        let cancel = CancellationToken::new();
        let place = (Some(port), cancel.clone());
        let (run, request) = self.new_task((session, kind), command, &worktree, place);
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let told = tx.clone();
            let work = async move {
                perform(&*backend, request, (session, kind, run), told, cancel).await
            };
            let result = guard(work).await;
            let _ = tx.send(Msg::Task(TaskMsg::Ended { session, kind, run, result })).await;
        });
        Ok(())
    }

    pub(super) fn stop_task(&mut self, session: SessionId, kind: TaskKind) -> Result<()> {
        if kind == TaskKind::Setup {
            return self.interrupt(session);
        }
        let entry = self.tasks.all.get_mut(&(session, kind));
        let entry =
            entry.filter(|entry| entry.task.alive()).because(Problem::NothingRunningHere)?;
        entry.task.status = TaskStatus::Stopping;
        entry.cancel.cancel();
        self.task_changed(session, kind);
        Ok(())
    }

    fn stop_tasks(&mut self, sessions: Vec<SessionId>) -> bool {
        let any = !sessions.is_empty();
        for session in sessions {
            let _ = self.stop_task(session, TaskKind::Start);
        }
        any
    }

    pub(super) fn stop_tasks_of(&mut self, session: SessionId) {
        let own = self.tasks.started_in(|entry| entry.task.session == session);
        self.stop_tasks(own);
    }

    pub(super) fn stop_tasks_in(&mut self, worktree: WorktreeId) -> bool {
        let here = self.tasks.started_in(|entry| entry.worktree == worktree);
        self.stop_tasks(here)
    }

    pub(super) fn forget_tasks(&mut self, session: SessionId) {
        self.tasks.all.retain(|(of, _), entry| *of != session || entry.task.alive());
    }

    pub(super) fn setup_waits(&mut self, session: SessionId, waits: bool) {
        let key = (session, TaskKind::Setup);
        let Some(entry) = self.tasks.all.get_mut(&key) else { return };
        if entry.task.waits != waits {
            entry.task.waits = waits;
            self.task_changed(session, TaskKind::Setup);
        }
    }

    pub(super) fn setup_over(&mut self, session: SessionId) {
        let key = (session, TaskKind::Setup);
        if let Some(entry) = self.tasks.all.get_mut(&key).filter(|entry| entry.task.alive()) {
            (entry.task.status, entry.task.ended_at) = (TaskStatus::Stopped, Some(now_ms()));
            self.task_changed(session, TaskKind::Setup);
        }
        self.setup_waits(session, false);
    }

    pub(super) fn read_output(
        &self,
        session: SessionId,
        kind: TaskKind,
        run: u32,
        start: u64,
    ) -> Reply {
        let entry = self.tasks.all.get(&(session, kind)).filter(|entry| entry.task.run == run);
        let Some(Entry { tail, .. }) = entry else {
            return Reply::Log { start, total: 0, lines: vec![] };
        };
        let (start, lines) = tail.read(start);
        Reply::Log { start, total: tail.next(), lines: fit_lines(lines) }
    }

    pub(super) fn task_msg(&mut self, msg: TaskMsg) {
        let (TaskMsg::Output { session, kind, run, .. }
        | TaskMsg::Ended { session, kind, run, .. }) = msg;
        let entry = self.tasks.all.get_mut(&(session, kind));
        let Some(entry) = entry.filter(|entry| entry.task.run == run) else { return };
        let result = match msg {
            TaskMsg::Output { output, .. } => {
                entry.tail.push(output);
                entry.task.lines = entry.tail.next();
                return self.task_changed(session, kind);
            }
            TaskMsg::Ended { result, .. } => result,
        };
        let worktree = entry.worktree;
        entry.task.ended_at = Some(now_ms());
        entry.task.status = match result {
            _ if entry.cancel.is_cancelled() => TaskStatus::Stopped,
            Ok(code) => TaskStatus::Ended { code },
            Err(e) => TaskStatus::Failed { failure: shown(&failure(e)) },
        };
        let (ready, stopped) = (entry.task.succeeded(), entry.task.status == TaskStatus::Stopped);
        if self.chat(session).is_err() {
            self.tasks.all.remove(&(session, kind));
        }
        match kind {
            TaskKind::Setup if ready => self.prepared(session, worktree),
            TaskKind::Setup if !stopped => {
                self.setup_waits(session, true);
                self.event(session, EventKind::Fault, Notice::NotPrepared);
            }
            _ => {}
        }
        self.task_changed(session, kind);
        if self.worktrees.is_retiring(worktree) {
            self.retire_now(worktree);
        }
    }
}

pub(super) async fn perform<B: Backend>(
    backend: &B,
    request: TaskRequest,
    (session, kind, run): (SessionId, TaskKind, u32),
    tx: mpsc::Sender<Msg>,
    cancel: CancellationToken,
) -> Result<Option<i32>> {
    let (output, mut told) = mpsc::channel(4);
    let relay = async {
        while let Some(output) = told.recv().await {
            let msg = TaskMsg::Output { session, kind, run, output };
            let _ = tx.send(Msg::Task(msg)).await;
        }
    };
    tokio::join!(backend.perform(request, output, cancel), relay).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(skipped: u64, lines: impl IntoIterator<Item = String>) -> Output {
        Output { skipped, lines: lines.into_iter().collect() }
    }

    #[test]
    fn the_output_kept_is_bounded_and_says_where_it_starts() {
        let mut tail = Tail::default();
        tail.push(output(0, (0..MAX_LINES + 5).map(|n| n.to_string())));
        assert_eq!((tail.first, tail.next(), tail.lines.len()), (5, 2005, MAX_LINES));
        let (start, lines) = tail.read(0);
        assert_eq!((start, lines.len(), lines[0].as_str()), (5, MAX_LOG_LINES as usize, "5"));
        assert_eq!(tail.read(2004).1, ["2004"]);
        assert_eq!(tail.read(9999), (2005, vec![]));

        tail.push(output(0, (0..100).map(|_| "x".repeat(MAX_BYTES / 10))));
        assert!(tail.bytes <= MAX_BYTES && tail.lines.len() == 10);
        let next = tail.next();
        tail.push(output(3, ["fin".into()]));
        assert_eq!((tail.first, tail.read(0).1), (next + 3, vec!["fin".to_owned()]));
        assert_eq!(tail.bytes, 3);
    }

    #[test]
    fn a_port_is_free_and_not_repeated() {
        let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy = busy.local_addr().map(|at| (busy, at.port())).unwrap();
        let port = free_port(Some(busy.1), &[]).unwrap();
        assert_ne!(port, busy.1, "lo usa otro programa");
        assert_eq!(free_port(Some(port), &[]).unwrap(), port, "conserva el suyo si puede");
        assert_ne!(free_port(Some(port), &[port]).unwrap(), port, "lo usa otra sesión");
    }
}
