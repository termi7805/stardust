use stardust_core::{ProjectId, ProjectTask, TaskKind, TaskStatus};

use super::*;

fn start(session: SessionId, command: &str) -> Command {
    Command::StartTask { session, kind: TaskKind::Start, command: command.into() }
}

fn again(session: SessionId, command: &str) -> Command {
    Command::StartTask { session, kind: TaskKind::Setup, command: command.into() }
}

fn stop(session: SessionId) -> Command {
    Command::StopTask { session, kind: TaskKind::Start }
}

impl Fake {
    fn commands(&self) -> Vec<String> {
        self.performed.borrow().iter().map(|request| request.command.clone()).collect()
    }
}

impl Client {
    async fn project(&mut self, daemon: &Daemon, setup: &str, start: &str) -> ProjectId {
        let repo = daemon.dir.path().join("repo");
        let created = self.call(Command::CreateProject { name: "Web".into(), repo }).await;
        let Ok(Reply::ProjectCreated { project }) = created else { panic!("{created:?}") };
        self.configure(project, setup, start).await;
        project
    }

    async fn configure(&mut self, project: ProjectId, setup: &str, start: &str) {
        let (setup, start) = (setup.into(), start.into());
        let defaults = ProjectDefaults { setup, start, ..ProjectDefaults::default() };
        let update = Command::UpdateProject { project, name: "Web".into(), defaults };
        self.call(update).await.unwrap();
    }

    async fn tasks(&mut self) -> Vec<ProjectTask> {
        match self.call(Command::Subscribe).await {
            Ok(Reply::State { tasks, .. }) => tasks,
            other => panic!("{other:?}"),
        }
    }

    async fn task(
        &mut self,
        session: SessionId,
        kind: TaskKind,
        done: impl Fn(&ProjectTask) -> bool,
    ) -> ProjectTask {
        for _ in 0..500 {
            let mut tasks = self.tasks().await.into_iter();
            let mine = |task: &ProjectTask| task.session == session && task.kind == kind;
            if let Some(task) = tasks.find(|task| mine(task) && done(task)) {
                return task;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se alcanza: {:#?}", self.tasks().await);
    }
}

#[test]
fn nothing_configured_changes_nothing() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "hola").await;
        c.turn(id).await;
        fs::write(c.worktree(id).await.path.join("package.json"), "{}").unwrap();
        c.project(&d, "", "").await;
        c.call(say(id, "sigue")).await.unwrap();
        c.turn(id).await;
        for command in ["", "npm start"] {
            let error = c.call(start(id, command)).await.unwrap_err();
            assert!(error.contains("no se ha ejecutado"), "{error}");
        }
        assert!(d.fake.commands().is_empty() && c.tasks().await.is_empty());
        assert!(!c.worktree(id).await.unprepared);
    });
}

#[test]
fn a_new_worktree_is_prepared_once_before_the_agent_starts() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let project = c.project(&d, "tarda", "").await;
        let id = c.open_in(Place::Project { project }, "hola").await;
        let task = c.task(id, TaskKind::Setup, |task| task.lines == 1).await;
        assert_eq!((task.status, task.port, task.waits), (TaskStatus::Running, None, false));
        assert_eq!(d.fake.talking.get(), 0, "el agente espera");
        let tree = c.worktree(id).await;
        assert!(tree.ready && tree.unprepared);
        let place = Place::Worktree { worktree: tree.id };
        let other = Command::Open {
            place: place.clone(),
            base: None,
            new_worktree: false,
            engine: Engine::default(),
            text: "yo también".into(),
            files: vec![],
            mode: None,
        };
        assert!(c.call(other).await.unwrap_err().contains("se está creando"));

        c.call(interrupt(id)).await.unwrap();
        assert_eq!(c.turn(id).await.0.status(), Status::Ended(How::Stopped));
        assert_eq!((d.fake.talking.get(), d.fake.performing.get()), (0, 0));
        assert_eq!(c.tasks().await[0].status, TaskStatus::Stopped);

        c.configure(project, "npm ci", "").await;
        c.call(say(id, "ahora sí")).await.unwrap();
        assert_eq!(c.turn(id).await.0.status(), Status::Ended(How::Done));
        c.call(say(id, "y más")).await.unwrap();
        c.turn(id).await;
        let other = c.open_in(place, "aquí mismo").await;
        c.turn(other).await;
        assert_eq!(d.fake.commands(), ["tarda", "npm ci"], "solo la primera vez");
        assert!(!c.worktree(id).await.unprepared);
        let read = Command::ReadOutput {
            session: id,
            kind: TaskKind::Setup,
            run: c.tasks().await[0].run,
            start: 0,
        };
        let Ok(Reply::Log { total: 1, lines, .. }) = c.call(read).await else { panic!() };
        assert_eq!(lines, ["$ npm ci"]);
    });
}

#[test]
fn a_failed_preparation_waits_for_the_person() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let project = c.project(&d, "falla", "").await;
        let id = c.open_in(Place::Project { project }, "hola").await;
        let failed = c.task(id, TaskKind::Setup, |task| task.waits).await;
        assert_eq!(failed.status, TaskStatus::Ended { code: Some(1) });
        assert_eq!(d.fake.talking.get(), 0);
        c.call(again(id, "falla")).await.unwrap();
        c.task(id, TaskKind::Setup, |task| task.waits && task.run > failed.run).await;
        c.configure(project, "npm ci", "").await;
        assert!(c.call(again(id, "falla")).await.unwrap_err().contains("no se ha ejecutado"));
        assert_eq!(d.fake.commands(), ["falla", "falla"]);
        c.call(again(id, "npm ci")).await.unwrap();
        assert_eq!(c.turn(id).await.0.status(), Status::Ended(How::Done));
        assert!(c.call(again(id, "npm ci")).await.is_err(), "ya no espera nada");

        c.configure(project, "falla", "").await;
        let id = c.open_in(Place::Project { project }, "otra").await;
        c.task(id, TaskKind::Setup, |task| task.waits).await;
        c.call(Command::SkipSetup { session: id }).await.unwrap();
        assert_eq!(c.turn(id).await.0.status(), Status::Ended(How::Done));
        assert!(!c.worktree(id).await.unprepared, "no vuelve a preguntar");
        assert!(c.call(Command::SkipSetup { session: id }).await.is_err());

        let id = c.open_in(Place::Project { project }, "y otra").await;
        c.task(id, TaskKind::Setup, |task| task.waits).await;
        c.call(interrupt(id)).await.unwrap();
        assert_eq!(c.turn(id).await.0.status(), Status::Ended(How::Stopped));
        assert!(!c.tasks().await.iter().any(|task| task.waits));
        c.call(say(id, "sigue")).await.unwrap();
        c.task(id, TaskKind::Setup, |task| task.waits).await;
        d.restart().await;
        let mut c = d.client().await;
        assert!(c.worktree(id).await.unprepared, "se recuerda al volver");
        assert!(c.tasks().await.is_empty());
    });
}

#[test]
fn only_the_exact_command_of_the_person_is_run() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "hola").await;
        c.turn(id).await;
        let project = c.project(&d, "", "sirve web").await;
        c.configure(project, "", "sirve otra").await;
        for changed in ["sirve web", "sirve otra ", "sirve otra; rm -rf ~", ""] {
            let error = c.call(start(id, changed)).await.unwrap_err();
            assert!(error.contains("no se ha ejecutado"), "{error}");
        }
        assert!(d.fake.commands().is_empty());
        c.call(start(id, "sirve otra")).await.unwrap();
        assert!(c.call(start(id, "sirve otra")).await.unwrap_err().contains("ya está en marcha"));
        assert_eq!(d.fake.commands(), ["sirve otra"]);
    });
}

#[test]
fn each_session_runs_the_project_with_its_own_port() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.project(&d, "", "sirve").await;
        let (first, second) = (c.open(&d, "una").await, c.open(&d, "dos").await);
        for id in [first, second] {
            c.turn(id).await;
            c.call(start(id, "sirve")).await.unwrap();
        }
        let running = |task: &ProjectTask| task.status == TaskStatus::Running;
        let port = c.task(first, TaskKind::Start, running).await.port.unwrap();
        assert_ne!(Some(port), c.task(second, TaskKind::Start, running).await.port);
        let asked: Vec<_> = d.fake.performed.borrow().iter().map(|r| r.port).collect();
        assert_eq!(asked[0], Some(port));
        c.call(say(first, "a la vez")).await.unwrap();
        c.turn(first).await;

        c.call(stop(first)).await.unwrap();
        let stopped = |task: &ProjectTask| task.status == TaskStatus::Stopped;
        c.task(first, TaskKind::Start, stopped).await;
        assert_eq!(d.fake.performing.get(), 1, "la otra sigue");
        assert!(c.call(stop(first)).await.unwrap_err().contains("no está en marcha"));
        c.call(start(first, "sirve")).await.unwrap();
        assert_eq!(c.task(first, TaskKind::Start, running).await.port, Some(port));
    });
}

#[test]
fn what_a_session_started_goes_with_it() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.project(&d, "", "sirve").await;
        let id = c.open(&d, "hola").await;
        c.turn(id).await;
        let stopped = |task: &ProjectTask| task.status == TaskStatus::Stopped;
        c.call(start(id, "sirve")).await.unwrap();
        c.call(Command::Archive { run: id.into(), archived: true }).await.unwrap();
        c.task(id, TaskKind::Start, stopped).await;
        assert!(c.call(start(id, "sirve")).await.is_err(), "archivada no se inicia");
        c.call(Command::Archive { run: id.into(), archived: false }).await.unwrap();

        for retire in [true, false] {
            c.call(start(id, "sirve")).await.unwrap();
            let tree = c.worktree(id).await;
            let worktree = tree.id;
            c.call(match retire {
                true => Command::RetireWorktree { worktree },
                false => Command::DiscardWorktree { worktree },
            })
            .await
            .unwrap();
            assert_eq!(d.fake.performing.get(), 0);
            assert!(!tree.path.exists());
            assert!(c.call(start(id, "sirve")).await.is_err(), "sin carpeta no se inicia");
            c.call(say(id, "vuelve")).await.unwrap();
            c.turn(id).await;
        }

        c.call(start(id, "sirve")).await.unwrap();
        c.call(delete(id)).await.unwrap();
        while d.fake.performing.get() > 0 {
            sleep(Duration::from_millis(5)).await;
        }
        for _ in 0..100 {
            if c.tasks().await.is_empty() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert!(c.tasks().await.is_empty());

        let id = c.open(&d, "otra").await;
        c.turn(id).await;
        c.call(start(id, "sirve")).await.unwrap();
        while d.fake.performing.get() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
        d.restart().await;
        assert_eq!(d.fake.performing.get(), 0, "cerrar el servicio lo para");
        assert!(d.client().await.tasks().await.is_empty());
    });
}
