use stardust_core::{ProjectTask, TaskKind, TaskStatus};

use super::*;
use crate::output::{Output, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DockTab {
    Project,
    Setup,
    Terminal(TerminalId),
    Events,
}

impl DockTab {
    fn task(self) -> Option<TaskKind> {
        match self {
            Self::Project => Some(TaskKind::Start),
            Self::Setup => Some(TaskKind::Setup),
            Self::Terminal(_) | Self::Events => None,
        }
    }
}

#[derive(Default)]
pub struct Tasks {
    all: Vec<ProjectTask>,
    pub output: Output,
    dock: Option<DockTab>,
}

fn clean_task(mut task: ProjectTask) -> ProjectTask {
    task.command = clean(&task.command, LINE_CHARS);
    task
}

impl Model {
    fn viewed(&self) -> Option<SessionId> {
        match self.view {
            View::Session(id) => Some(id),
            _ => None,
        }
    }

    pub fn task(&self, session: SessionId, kind: TaskKind) -> Option<&ProjectTask> {
        self.tasks.all.iter().find(|task| (task.session, task.kind) == (session, kind))
    }

    pub fn running(&self, session: SessionId) -> Option<&ProjectTask> {
        self.task(session, TaskKind::Start).filter(|task| task.alive())
    }

    pub fn setup_waits(&self, session: SessionId) -> bool {
        self.task(session, TaskKind::Setup).is_some_and(|task| task.waits)
    }

    pub fn command(&self, session: SessionId, kind: TaskKind) -> Option<&str> {
        let repo = &self.worktree(self.session(session)?.worktree)?.repo;
        let defaults = &self.project(self.project_of(repo)?)?.defaults;
        let command = match kind {
            TaskKind::Setup => &defaults.setup,
            TaskKind::Start => &defaults.start,
        };
        Some(command.as_str()).filter(|command| !command.trim().is_empty())
    }

    pub fn starts(&self, session: SessionId) -> bool {
        let ready = self.session(session).filter(|s| !s.archived);
        let worktree = ready.and_then(|s| self.worktree(s.worktree));
        self.running(session).is_none()
            && self.command(session, TaskKind::Start).is_some()
            && worktree.is_some_and(|w| w.ready && self.enters(w))
    }

    pub fn stops(&self, session: SessionId) -> bool {
        self.online()
            && self.running(session).is_some_and(|task| task.status == TaskStatus::Running)
    }

    pub fn dock_tabs(&self) -> Vec<DockTab> {
        let has = |kind| self.viewed().is_some_and(|id| self.task(id, kind).is_some());
        let set = self.viewed().is_some_and(|id| self.command(id, TaskKind::Start).is_some());
        let project = (set || has(TaskKind::Start)).then_some(DockTab::Project);
        let setup = has(TaskKind::Setup).then_some(DockTab::Setup);
        let terminals = self.terminals_here().map(|terminal| DockTab::Terminal(terminal.id));
        let tasks = [project, setup].into_iter().flatten();
        tasks.chain(terminals).chain([DockTab::Events]).collect()
    }

    pub fn dock(&self) -> Option<DockTab> {
        let wanted = self.tasks.dock?;
        match wanted {
            _ if self.dock_tabs().contains(&wanted) => Some(wanted),
            DockTab::Terminal(_) => self.latest_terminal().map(DockTab::Terminal),
            _ => None,
        }
    }

    pub fn show_dock(&mut self, tab: Option<DockTab>) {
        match tab {
            Some(DockTab::Terminal(id)) => self.used_terminal(id),
            Some(DockTab::Project | DockTab::Setup) => self.terminals.rest(self.owner_here()),
            Some(DockTab::Events) | None => {}
        }
        self.tasks.dock = tab;
        self.changes |= Changes::DOCK;
    }

    pub fn show_panel(&mut self) -> bool {
        let latest = self.latest_terminal().map(DockTab::Terminal);
        let latest = latest.filter(|_| !self.terminals.rests(self.owner_here()));
        let tasks = [DockTab::Project, DockTab::Setup].into_iter();
        let tab = latest.or_else(|| tasks.into_iter().find(|tab| self.dock_tabs().contains(tab)));
        if tab.is_some() {
            self.show_dock(tab);
        }
        tab.is_some()
    }

    pub fn toggle_dock(&mut self, tab: DockTab) {
        if !self.dock_tabs().contains(&tab) {
            return self.inform(match self.viewed() {
                Some(_) => live!(serving.nothing_set),
                None => live!(serving.no_session),
            });
        }
        self.show_dock((self.dock() != Some(tab)).then_some(tab));
    }

    pub fn output(&self) -> &Output {
        &self.tasks.output
    }

    pub fn follow_output(&mut self) {
        let kind = self.dock().and_then(DockTab::task);
        let task = kind.and_then(|kind| self.task(self.viewed()?, kind));
        let (source, total) = (task.map(Source::from), task.map_or(0, |task| task.lines));
        if self.tasks.output.follow(source) {
            self.changes |= Changes::OUTPUT;
        }
        if !self.online() {
            return;
        }
        let Some((source, start)) = self.tasks.output.want(total) else { return };
        let Source { session, kind, run } = source;
        let command = Command::ReadOutput { session, kind, run, start };
        if let Err(e) = self.request(command, Pending::Output(source)) {
            self.tasks.output.disconnected();
            self.fail(e);
        }
    }

    pub(super) fn output_read(&mut self, source: Source, result: Result<Reply, Live>) {
        let read = match result {
            Ok(Reply::Log { start, lines, .. }) => (start, lines),
            Ok(_) => return self.fail(live!(link.unexpected_reply)),
            Err(e) => return self.fail(e),
        };
        if self.tasks.output.receive(source, read) {
            self.changes |= Changes::OUTPUT;
            self.follow_output();
        }
    }

    pub(super) fn tasks_read(&mut self, tasks: Vec<ProjectTask>) {
        self.tasks.all = tasks.into_iter().map(clean_task).collect();
        self.tasks.output = Output::default();
        self.changes |= Changes::OUTPUT | Changes::DOCK | Changes::SESSIONS;
        self.follow_output();
    }

    pub(super) fn forget_tasks(&mut self, session: SessionId) {
        self.tasks.all.retain(|task| task.session != session);
        self.changes |= Changes::DOCK;
    }

    pub(super) fn put_task(&mut self, task: ProjectTask) {
        let task = clean_task(task);
        let (session, kind) = (task.session, task.kind);
        let Some(title) = self.session(session).map(|session| session.title.clone()) else {
            return;
        };
        let old = self.task(session, kind).filter(|old| old.run == task.run);
        let look = |task: &ProjectTask| (task.status.clone(), task.waits);
        let changed = old.is_none_or(|old| look(old) != look(&task));
        let was_alive = old.is_some_and(ProjectTask::alive);
        if task.waits && !self.setup_waits(session) {
            self.alert(Target::Session(session), &title, Reason::Unprepared);
        }
        if kind == TaskKind::Start && was_alive {
            match task.status {
                TaskStatus::Ended { code: Some(0) } => {
                    self.inform(live!(serving.ended_well, name = title));
                }
                TaskStatus::Ended { .. } | TaskStatus::Failed { .. } => {
                    self.fail(live!(serving.ended_badly, name = title));
                }
                _ => {}
            }
        }
        match self.tasks.all.iter_mut().find(|t| (t.session, t.kind) == (session, kind)) {
            Some(known) => *known = task,
            None => self.tasks.all.push(task),
        }
        if changed {
            self.changes |= Changes::DOCK | Changes::SESSIONS;
        }
        self.follow_output();
    }

    fn order_task(&mut self, command: Command) {
        if let Err(e) = self.request(command, Pending::Quiet) {
            self.fail(e);
        }
    }

    pub fn start_task(&mut self, session: SessionId, kind: TaskKind) {
        let Some(command) = self.command(session, kind).map(str::to_owned) else {
            return self.inform(live!(serving.nothing_set));
        };
        if kind == TaskKind::Start && !self.starts(session) {
            return self.inform(live!(serving.not_now));
        }
        self.order_task(Command::StartTask { session, kind, command });
        if self.viewed() == Some(session) && kind == TaskKind::Start {
            self.show_dock(Some(DockTab::Project));
        }
    }

    pub fn stop_task(&mut self, session: SessionId, kind: TaskKind) {
        self.order_task(Command::StopTask { session, kind });
    }

    pub fn skip_setup(&mut self, session: SessionId) {
        self.order_task(Command::SkipSetup { session });
    }

    pub fn start_here(&mut self) {
        match self.viewed() {
            Some(session) => self.start_task(session, TaskKind::Start),
            None => self.inform(live!(serving.no_session)),
        }
    }

    pub fn stop_here(&mut self) {
        if let Some(session) = self.viewed().filter(|session| self.stops(*session)) {
            self.stop_task(session, TaskKind::Start);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use stardust_core::WorktreeStatus;

    use super::{
        super::tests::{at_gate, reply, sent, session, worktree},
        *,
    };

    const OPEN: SessionId = SessionId(3);

    fn send(model: &mut Model, message: ServerMessage) {
        model.receive(Incoming::Message(message));
    }

    fn configure(model: &mut Model, start: &str) {
        let defaults = ProjectDefaults { start: start.into(), ..ProjectDefaults::default() };
        let project = Project {
            id: ProjectId(1),
            name: "Web".into(),
            repo: "/r".into(),
            created_at: 0,
            defaults,
        };
        send(model, ServerMessage::Project { project });
    }

    fn opened(start: &str) -> (Model, Receiver<Vec<u8>>) {
        let (mut model, rx) = super::super::tests::model(at_gate("aaa1"));
        send(&mut model, ServerMessage::Run(session().run().into()));
        send(&mut model, ServerMessage::Worktree { worktree: worktree(8, "/r", None) });
        configure(&mut model, start);
        model.open_session(OPEN);
        sent(&rx);
        (model, rx)
    }

    fn task(kind: TaskKind, status: TaskStatus, lines: u64) -> ServerMessage {
        let mut task = ProjectTask::new(OPEN, kind, 1, "npm run dev".into(), 1);
        (task.status, task.lines, task.port) = (status, lines, Some(4100));
        ServerMessage::Task { task }
    }

    #[test]
    fn without_a_start_command_nothing_shows() {
        let (mut model, rx) = opened("");
        assert_eq!(model.dock_tabs(), [DockTab::Events]);
        assert!(!model.starts(OPEN));
        model.toggle_dock(DockTab::Project);
        model.start_here();
        assert_eq!(model.dock(), None);
        assert!(sent(&rx).is_empty(), "no se pide nada");
    }

    #[test]
    fn the_command_sent_is_the_one_on_screen() {
        let (mut model, rx) = opened("npm run dev");
        assert!(model.starts(OPEN) && !model.stops(OPEN));
        configure(&mut model, "npm run otra");
        model.start_here();
        assert_eq!(model.dock(), Some(DockTab::Project), "se ve lo que hace");
        let asked = sent(&rx).remove(0).command;
        let Command::StartTask { session: OPEN, kind: TaskKind::Start, command } = asked else {
            panic!("{asked:?}")
        };
        assert_eq!(command, "npm run otra");

        send(&mut model, task(TaskKind::Start, TaskStatus::Running, 0));
        assert!(!model.starts(OPEN) && model.stops(OPEN));
        model.stop_here();
        assert!(matches!(sent(&rx).remove(0).command, Command::StopTask { session: OPEN, .. }));
    }

    #[test]
    fn a_worktree_that_is_not_ready_does_not_start() {
        let (mut model, _rx) = opened("npm run dev");
        let ready = worktree(8, "/r", None);
        for not_yet in [
            Worktree { ready: false, ..ready.clone() },
            Worktree { status: WorktreeStatus::Busy, unprepared: true, ..ready.clone() },
            Worktree { status: WorktreeStatus::Retiring, ..ready },
        ] {
            send(&mut model, ServerMessage::Worktree { worktree: not_yet });
            assert!(!model.starts(OPEN));
        }
    }

    #[test]
    fn output_is_only_read_while_its_tab_is_seen() {
        let (mut model, rx) = opened("npm run dev");
        send(&mut model, task(TaskKind::Start, TaskStatus::Running, 5));
        assert!(sent(&rx).is_empty(), "el panel está cerrado");
        model.toggle_dock(DockTab::Project);
        model.follow_output();
        let asked = sent(&rx).remove(0);
        assert!(matches!(asked.command, Command::ReadOutput { start: 0, run: 1, .. }));
        send(&mut model, task(TaskKind::Start, TaskStatus::Running, 7));
        assert!(sent(&rx).is_empty(), "una petición cada vez");
        let lines = (0..5).map(|n| n.to_string()).collect();
        reply(&mut model, asked.id, Ok(Reply::Log { start: 0, total: 7, lines }));
        assert_eq!(model.output().lines().len(), 5);
        assert!(matches!(sent(&rx).remove(0).command, Command::ReadOutput { start: 5, .. }));

        model.show(View::Home);
        assert_eq!(model.dock(), None, "no es de esta vista");
        model.open_session(OPEN);
        assert_eq!(model.dock(), Some(DockTab::Project));
    }

    #[test]
    fn an_unexpected_end_and_a_failed_preparation_are_told() {
        let (mut model, _rx) = opened("npm run dev");
        send(&mut model, task(TaskKind::Start, TaskStatus::Running, 0));
        send(&mut model, task(TaskKind::Start, TaskStatus::Stopped, 0));
        assert!(model.notice.is_none(), "lo ha parado la persona");
        send(&mut model, task(TaskKind::Start, TaskStatus::Running, 0));
        send(&mut model, task(TaskKind::Start, TaskStatus::Ended { code: Some(1) }, 0));
        assert!(model.notice.take().unwrap().error);

        let ServerMessage::Task { task: mut failed } =
            task(TaskKind::Setup, TaskStatus::Ended { code: Some(1) }, 0)
        else {
            unreachable!()
        };
        failed.waits = true;
        send(&mut model, ServerMessage::Task { task: failed.clone() });
        send(&mut model, ServerMessage::Task { task: failed });
        let reasons: Vec<_> = model.alerts.iter().map(|alert| alert.reason).collect();
        assert_eq!(reasons, [Reason::Unprepared], "se avisa una vez");
        assert!(model.pending_sessions().any(|session| session.id == OPEN));
        assert!(model.dock_tabs().contains(&DockTab::Setup));

        send(&mut model, ServerMessage::RunRemoved { run: OPEN.into() });
        assert!(model.task(OPEN, TaskKind::Setup).is_none());
    }
}
