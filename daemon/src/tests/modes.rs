use stardust_core::{PermissionDecision, PermissionMode, run::Ask};

use super::*;

#[tokio::test]
async fn permission_modes_resolve_persist_and_reject_unsupported() {
    LocalSet::new()
        .run_until(async {
            let mut d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;

            let Ok(Reply::State { permission_mode, .. }) = c.call(Command::Subscribe).await else {
                panic!()
            };
            assert_eq!(permission_mode, PermissionMode::Sandbox);

            let repo = d.dir.path().join("repo");
            let Ok(Reply::ProjectCreated { project }) =
                c.call(Command::CreateProject { name: "Demo".into(), repo: repo.clone() }).await
            else {
                panic!()
            };

            let s_inherit = c.open_in(Place::Project { project }, "hola").await;
            let (run, _) = c.turn(s_inherit).await;
            assert_eq!(run.mode(), PermissionMode::Sandbox);
            assert_eq!(d.fake.modes.borrow().last(), Some(&PermissionMode::Sandbox));

            c.call(Command::SetPermissionDefault { mode: PermissionMode::Ask }).await.unwrap();
            let run = c.sessions().await.into_iter().find(|r| r.id() == s_inherit.into()).unwrap();
            assert_eq!(run.mode(), PermissionMode::Ask);

            let defaults = ProjectDefaults {
                permission_mode: Some(PermissionMode::Automatic),
                ..ProjectDefaults::default()
            };
            c.call(Command::UpdateProject { project, name: "Demo".into(), defaults })
                .await
                .unwrap();
            let run = c.sessions().await.into_iter().find(|r| r.id() == s_inherit.into()).unwrap();
            assert_eq!((run.mode(), run.own_mode()), (PermissionMode::Automatic, false));

            c.call(Command::SetMode {
                run: s_inherit.into(),
                mode: Some(PermissionMode::FullAccess),
            })
            .await
            .unwrap();
            let run = c.sessions().await.into_iter().find(|r| r.id() == s_inherit.into()).unwrap();
            assert_eq!((run.mode(), run.own_mode()), (PermissionMode::FullAccess, true));

            c.call(Command::SetPermissionDefault { mode: PermissionMode::Sandbox }).await.unwrap();
            let run = c.sessions().await.into_iter().find(|r| r.id() == s_inherit.into()).unwrap();
            assert_eq!((run.mode(), run.own_mode()), (PermissionMode::FullAccess, true));

            let bad = Command::Open {
                place: Place::Project { project },
                base: None,
                new_worktree: true,
                engine: Engine::new(Tool::Opencode, Some("a/m")),
                text: "hola".into(),
                files: vec![],
                mode: Some(PermissionMode::Automatic),
            };
            let err = c.call(bad).await.unwrap_err();
            assert!(err.contains("OpenCode"), "{err}");

            d.restart().await;
            let mut c = d.client().await;
            let Ok(Reply::State { permission_mode, runs, .. }) = c.call(Command::Subscribe).await
            else {
                panic!()
            };
            assert_eq!(permission_mode, PermissionMode::Sandbox);
            let run = runs.into_iter().find(|o| o.run.id() == s_inherit.into()).unwrap().run;
            assert_eq!((run.mode(), run.own_mode()), (PermissionMode::FullAccess, true));
        })
        .await;
}

#[tokio::test]
async fn without_a_sandbox_the_default_is_ask_and_choosing_it_is_refused() {
    LocalSet::new()
        .run_until(async {
            let d = Daemon::new(Fake { exposed: Cell::new(true), ..Fake::default() }).await;
            let mut c = d.client().await;
            let Ok(Reply::State { permission_mode, events, .. }) = c.call(Command::Subscribe).await
            else {
                panic!()
            };
            assert_eq!(permission_mode, PermissionMode::Ask);
            assert!(events.is_empty(), "{events:?}");

            let repo = d.dir.path().join("repo");
            let create = Command::CreateProject { name: "Demo".into(), repo };
            let Ok(Reply::ProjectCreated { project }) = c.call(create).await else { panic!() };
            let id = c.open_in(Place::Project { project }, "hola").await;
            let (run, _) = c.turn(id).await;
            assert_eq!(run.mode(), PermissionMode::Ask);
            assert_eq!(d.fake.modes.borrow().as_slice(), [PermissionMode::Ask]);

            let sandbox = Some(PermissionMode::Sandbox);
            let defaults = ProjectDefaults { permission_mode: sandbox, ..Default::default() };
            for command in [
                Command::SetPermissionDefault { mode: PermissionMode::Sandbox },
                Command::UpdateProject { project, name: "Demo".into(), defaults },
                Command::SetMode { run: id.into(), mode: sandbox },
            ] {
                let refused = c.call(command).await.unwrap_err();
                assert!(refused.contains("jaula"), "{refused}");
            }
            let run = c.sessions().await.into_iter().find(|r| r.id() == id.into()).unwrap();
            assert_eq!(run.mode(), PermissionMode::Ask);
        })
        .await;
}

#[tokio::test]
async fn with_the_session_of_the_computer_only_what_is_new_starts_asking() {
    LocalSet::new()
        .run_until(async {
            let d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            let (sandbox, ask) = (PermissionMode::Sandbox, PermissionMode::Ask);
            let repo = d.dir.path().join("repo");
            let create = Command::CreateProject { name: "Demo".into(), repo };
            let Ok(Reply::ProjectCreated { project }) = c.call(create).await else { panic!() };
            let place = Place::Project { project };
            let before = c.open_in(place.clone(), "hola").await;
            assert_eq!(c.turn(before).await.0.mode(), sandbox);

            d.fake.shares.set(true);
            let refused = c.call(say(before, "sigue")).await.unwrap_err();
            assert!(refused.contains("Inicia sesión en Stardust"), "{refused}");
            let new = c.open_in(place.clone(), "hola").await;
            let run = c.turn(new).await.0;
            assert_eq!((run.mode(), run.own_mode()), (ask, true));
            assert_eq!(d.fake.modes.borrow().as_slice(), [sandbox, ask]);

            let mode = Some(sandbox);
            c.call(Command::SetMode { run: new.into(), mode }).await.unwrap_err();
            let defaults = ProjectDefaults { permission_mode: mode, ..Default::default() };
            let update = Command::UpdateProject { project, name: "Demo".into(), defaults };
            c.call(update).await.unwrap();
            let open = |place, engine| Command::Open {
                place,
                base: None,
                new_worktree: true,
                engine,
                text: "hola".into(),
                files: vec![],
                mode: None,
            };
            c.call(open(place.clone(), Engine::default())).await.unwrap_err();
            let codex = Engine::new(Tool::Codex, None);
            c.call(open(place, codex)).await.unwrap();
            assert_eq!(d.fake.modes.borrow().last(), Some(&sandbox));

            d.fake.shares.set(false);
            c.call(say(before, "sigue")).await.unwrap();
            assert_eq!(c.turn(before).await.0.mode(), sandbox);
        })
        .await;
}

#[tokio::test]
async fn a_workflow_leaves_the_sandbox_only_if_all_its_agents_need_it() {
    LocalSet::new()
        .run_until(async {
            let d = Daemon::new(Fake { shares: Cell::new(true), ..Fake::default() }).await;
            let mut c = d.client().await;
            let mut spec = d.spec();
            let agents = |spec: &mut JobSpec, tool| {
                for node in &mut spec.workflow.nodes {
                    if let NodeKind::Agent { engine, .. } = &mut node.kind {
                        *engine = Engine::new(tool, None);
                    }
                }
            };
            agents(&mut spec, Tool::Claude);
            let saved = JobSpec { permission_mode: Some(PermissionMode::Sandbox), ..spec.clone() };
            c.call(Command::Create { spec: saved }).await.unwrap_err();
            c.create(spec.clone()).await;
            assert_eq!(c.job().await.spec.permission_mode, Some(PermissionMode::Ask));
            let first = spec.workflow.nodes.iter_mut().find_map(|node| match &mut node.kind {
                NodeKind::Agent { engine, .. } => Some(engine),
                _ => None,
            });
            *first.unwrap() = Engine::new(Tool::Codex, None);
            let mixed = c.call(Command::Create { spec }).await;
            assert!(mixed.is_err());
        })
        .await;
}

#[tokio::test]
async fn what_was_saved_with_a_sandbox_falls_back_to_ask_and_says_so() {
    LocalSet::new()
        .run_until(async {
            let mut d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            let sandbox = Some(PermissionMode::Sandbox);
            let repo = d.dir.path().join("repo");
            let create = Command::CreateProject { name: "Demo".into(), repo };
            let Ok(Reply::ProjectCreated { project }) = c.call(create).await else { panic!() };
            let own = c.open_in(Place::Project { project }, "hola").await;
            c.turn(own).await;
            let inherits = c.open_in(Place::Project { project }, "hola").await;
            c.turn(inherits).await;
            c.call(Command::SetMode { run: own.into(), mode: sandbox }).await.unwrap();
            let defaults = ProjectDefaults { permission_mode: sandbox, ..Default::default() };
            let update = Command::UpdateProject { project, name: "Demo".into(), defaults };
            c.call(update).await.unwrap();
            let spec = JobSpec { permission_mode: sandbox, ..d.spec() };
            c.call(Command::Create { spec }).await.unwrap();
            c.call(Command::SetPermissionDefault { mode: PermissionMode::Sandbox }).await.unwrap();

            d.fake.exposed.set(true);
            let mut told = 0;
            for _ in 0..2 {
                d.restart().await;
                let mut c = d.client().await;
                let state = c.call(Command::Subscribe).await;
                let Ok(Reply::State { permission_mode, runs, projects, events, .. }) = state else {
                    panic!()
                };
                assert_eq!(permission_mode, PermissionMode::Ask);
                assert_eq!(projects[0].defaults.permission_mode, Some(PermissionMode::Ask));
                assert_eq!(runs.len(), 3);
                for outline in runs {
                    let run = outline.run;
                    assert_eq!(run.mode(), PermissionMode::Ask);
                    assert_eq!(run.own_mode(), run.id() != inherits.into());
                }
                told = events
                    .iter()
                    .filter(|e| matches!(e.notice, Notice::SandboxUnavailable { .. }))
                    .count();
                assert_eq!(told, 4);
            }
            assert_eq!(told, 4);
        })
        .await;
}

#[tokio::test]
async fn ask_mode_prompts_and_settles_and_closed_app_denies() {
    LocalSet::new()
        .run_until(async {
            let d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            let _ = c.call(Command::Subscribe).await.unwrap();
            let place = Place::Folder { repo: d.dir.path().join("repo") };

            let open = |text: &str| Command::Open {
                place: place.clone(),
                base: None,
                new_worktree: true,
                engine: Engine::default(),
                text: text.into(),
                files: vec![],
                mode: Some(PermissionMode::Ask),
            };
            let Ok(Reply::Created { run: RunId::Session(id) }) = c.call(open("pide permiso")).await
            else {
                panic!()
            };

            let need_id = loop {
                let sessions = c.sessions().await;
                let run = sessions.into_iter().find(|r| r.id() == id.into()).unwrap();
                if let Some((_, need)) = run.needs().next() {
                    assert_eq!(run.status(), Status::Waiting);
                    assert_eq!(
                        need.ask,
                        Ask::Permission {
                            tool: "Bash".into(),
                            detail: "cargo test".into(),
                            allow_session: true,
                        }
                    );
                    break need.id.clone();
                }
                sleep(Duration::from_millis(10)).await;
            };

            c.call(Command::Order {
                run: id.into(),
                order: Order::Decide {
                    step: Id::chat(),
                    need: need_id,
                    decision: PermissionDecision::AllowOnce,
                },
            })
            .await
            .unwrap();
            let (run, _) = c.turn(id).await;
            assert_eq!(run.status(), Status::Ended(How::Done));
            assert_eq!(d.fake.decisions.borrow().as_slice(), [PermissionDecision::AllowOnce]);

            drop(c);
            sleep(Duration::from_millis(50)).await;
            let mut opener = d.client().await;
            let Ok(Reply::Created { run: RunId::Session(id2) }) =
                opener.call(open("pide permiso")).await
            else {
                panic!()
            };
            for _ in 0..200 {
                if d.fake.decisions.borrow().len() == 2 {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(
                d.fake.decisions.borrow().as_slice(),
                [PermissionDecision::AllowOnce, PermissionDecision::Deny]
            );
            let (run2, _) = opener.turn(id2).await;
            assert_eq!(run2.status(), Status::Ended(How::Done));
        })
        .await;
}

#[tokio::test]
async fn workflow_command_in_ask_mode_waits_for_decision_without_failing() {
    LocalSet::new()
        .run_until(async {
            let d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            let _ = c.call(Command::Subscribe).await.unwrap();

            let mut spec = d.spec();
            spec.permission_mode = Some(PermissionMode::Ask);
            let Ok(Reply::Created { run: RunId::Workflow(wf_id) }) =
                c.call(Command::Create { spec }).await
            else {
                panic!()
            };

            let (step_id, need_id) = loop {
                let Ok(Reply::State { runs, .. }) = c.call(Command::Subscribe).await else {
                    panic!()
                };
                if let Some(outline) = runs.into_iter().find(|o| o.run.id() == wf_id.into()) {
                    assert_eq!(outline.run.mode(), PermissionMode::Ask);
                    if let Some((step, need)) = outline.run.needs().next()
                        && matches!(need.ask, Ask::Permission { .. })
                    {
                        assert_eq!(outline.run.status(), Status::Waiting);
                        break (step.info.id.clone(), need.id.clone());
                    }
                }
                sleep(Duration::from_millis(10)).await;
            };

            c.call(Command::Order {
                run: wf_id.into(),
                order: Order::Decide {
                    step: step_id,
                    need: need_id,
                    decision: PermissionDecision::AllowOnce,
                },
            })
            .await
            .unwrap();

            loop {
                let Ok(Reply::State { runs, .. }) = c.call(Command::Subscribe).await else {
                    panic!()
                };
                let outline = runs.into_iter().find(|o| o.run.id() == wf_id.into()).unwrap();
                if outline.run.needs().any(|(_, n)| matches!(n.ask, Ask::Approve { .. })) {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
}
