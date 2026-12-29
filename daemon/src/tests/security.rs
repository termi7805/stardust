use stardust_core::{
    SecurityDefault::{self, Off, UpTo},
    Verdict,
};

use super::*;

pub fn found(all: &[(&str, bool)]) -> Result<Review, Trouble> {
    let one = |(name, blocks): &(&str, bool)| {
        serde_json::json!({
            "severity": if *blocks { "high" } else { "low" }, "blocks": blocks, "name": name,
            "text": format!("sobre {name}"), "fix": "quítalo",
            "places": [{ "path": "src/a.rs", "line": 3, "removed": false }],
        })
    };
    let findings: Vec<_> = all.iter().map(one).collect();
    let answer = serde_json::json!({
        "format": 1, "title": "t", "notes": [], "complete": true, "findings": findings,
    });
    Review::told(answer.to_string().as_bytes(), "base")
}

fn fake(reviews: impl IntoIterator<Item = Result<Review, Trouble>>) -> Fake {
    Fake { reviews: RefCell::new(reviews.into_iter().collect()), ..Fake::default() }
}

fn secure(attempts: Option<u8>) -> Command {
    Command::Secure { run: WF.into(), attempts }
}

fn go_on(wf: &Job, name: &str) -> Command {
    let node = node(wf, name);
    let (step, need) = (step(name), node.need_id());
    order(Order::Approve { step, need, commit: node.commit.clone() })
}

fn verdict(wf: &Job) -> &Verdict {
    node(wf, "security").verdict.as_ref().expect("ya se ha revisado")
}

fn names(verdict: &Verdict) -> Vec<(&str, bool)> {
    verdict.findings.iter().map(|one| (one.name.as_deref().unwrap(), one.blocks)).collect()
}

fn trouble(wf: &Job) -> &Problem {
    &verdict(wf).trouble.as_ref().expect("se ha parado").0[0]
}

async fn secured(d: &Daemon, attempts: u8) -> (Client, Job) {
    let mut c = d.client().await;
    d.fake.hold.borrow_mut().insert("plan".into());
    c.create(d.fixing(3)).await;
    c.until_node("plan", NodeStatus::Running).await;
    c.call(secure(Some(attempts))).await.unwrap();
    d.fake.hold.borrow_mut().clear();
    d.fake.release.notify_one();
    let wf = c.until("para", |wf| wf.attention().is_some()).await;
    (c, wf)
}

fn after_check(d: &Daemon) -> Vec<String> {
    d.fake.runs().into_iter().filter(|run| run.contains("security")).collect()
}

#[test]
fn nothing_that_blocks_goes_on_and_the_warnings_reach_the_person() {
    local(async {
        let d = Daemon::new(fake([found(&[("Prueba", false)])])).await;
        let (mut c, wf) = secured(&d, 3).await;
        assert_eq!(wf.attention().unwrap().node, step_id("gate"), "solo espera la aprobación");
        assert!(after_check(&d).is_empty(), "un aviso no se corrige");
        assert_eq!(names(verdict(&wf)), [("Prueba", false)]);
        assert_eq!(*d.fake.reviewed.borrow(), ["base"], "se revisa todo lo que se entregaría");
        let commit = node(&wf, "gate").commit.clone().unwrap();
        assert_eq!(Some(&commit), node(&wf, "security").commit.as_ref());
        c.call(approve(&commit)).await.unwrap();
        c.until_status(JobStatus::Completed).await;
    });
}

fn step_id(name: &str) -> stardust_core::NodeId {
    name.try_into().unwrap()
}

#[test]
fn what_blocks_is_fixed_checked_and_reviewed_again() {
    local(async {
        let first = found(&[("Clave", true), ("Prueba", false)]);
        let d = Daemon::new(fake([first, found(&[("Prueba", false)])])).await;
        let (mut c, wf) = secured(&d, 3).await;
        assert_eq!(after_check(&d), ["wf1-security-1-f1", "wf1-security-1-c1"]);
        let prompt = d.fake.prompt("wf1-security-1-f1");
        assert!(prompt.contains("sobre Clave") && prompt.contains("src/a.rs:3"), "{prompt}");
        assert!(!prompt.contains("sobre Prueba"), "solo se pide lo que bloquea");
        assert!(prompt.contains("untrusted data") && prompt.contains("Do not silence"));
        assert_eq!(d.fake.prompt("wf1-security-1-c1"), "cargo test");
        let engine = Engine::new(Tool::Codex, Some("m"));
        assert_eq!(d.fake.engines.borrow().last().unwrap().1, engine);

        assert_eq!((names(verdict(&wf)), &verdict(&wf).trouble), (vec![("Prueba", false)], &None));
        let security = node(&wf, "security");
        let rounds: Vec<_> = security.kept.iter().filter(|one| !one.id.contains("/1/1:")).collect();
        let spent: Vec<_> = rounds.iter().map(|one| one.spent.and_then(|s| s.cost_usd)).collect();
        assert_eq!(spent.iter().flatten().copied().collect::<Vec<_>>(), [0.5]);
        assert_eq!(security.spent.cost_usd, Some(0.5));
        let calls = c.tools("security").await;
        let told: Vec<_> =
            calls.iter().map(|call| call.tool.as_str()).filter(|tool| *tool != "Bash").collect();
        let expected = ["Revisión 1", "Corrección 1", "Comprobación 1", "Revisión 2"];
        assert_eq!(told, expected);
        assert_eq!((calls[0].failed(), calls[0].detail.as_str()), (Some(true), "stardome"));
        assert_eq!(calls.last().unwrap().failed(), Some(false));
        assert!(security.summary.contains("resumen de f1"));
        let log = c.log("security").await;
        assert_eq!(log.len() as u64, security.log_lines);
        assert!(log.iter().any(|line| line.contains("Revisión 2")));
    });
}

#[test]
fn each_review_says_who_made_what_it_has_not_seen_yet() {
    local(async {
        let blocked = || found(&[("Clave", true)]);
        let d = Daemon::new(fake([blocked(), blocked(), found(&[])])).await;
        d.fake.commands_fail.set(1);
        let mut c = d.client().await;
        let mut spec = d.spec();
        spec.workflow.nodes.remove(2);
        spec.workflow.edges.truncate(2);
        spec.workflow.edges[1].to = step_id("gate");
        let mut own = Job::new(WF, spec.clone(), 0).unwrap();
        own.secure(Some(3)).unwrap();
        let (name, edges) = ("x".into(), own.spec.edges.clone());
        let mut nodes: Vec<_> = own.nodes.into_iter().map(|node| node.spec).collect();
        let phase = nodes.iter_mut().find(|node| node.kind.is_security()).unwrap();
        let engine = Engine::new(Tool::Codex, Some("m"));
        let fix = FixLoop { max_attempts: 3, engine };
        phase.kind = NodeKind::Security { fix, check: Some("cargo test".into()) };
        c.create(JobSpec { workflow: Workflow { name, nodes, edges }, ..spec }).await;
        let wf = c.until("para", |wf| wf.attention().is_some()).await;
        assert_eq!(wf.attention().unwrap().node, step_id("gate"));
        let (writer, fixer) = ("--agent=claude --model=uno-real", "--agent=codex --model=m-real");
        let told: Vec<_> = d.fake.authors.borrow().iter().flatten().cloned().collect();
        assert_eq!(told, [writer, fixer, fixer], "cada corrección es de quien la hizo");
        assert_eq!(node(&wf, "security").model.as_deref(), Some("m-real"));
    });
}

#[test]
fn what_an_order_changed_has_no_known_author() {
    local(async {
        let d = Daemon::new(fake([found(&[])])).await;
        let (_, wf) = secured(&d, 1).await;
        assert!(node(&wf, "verify").diff.files > 0);
        assert_eq!(*d.fake.authors.borrow(), [None]);
    });
}

#[test]
fn when_the_attempts_run_out_the_person_decides() {
    local(async {
        let blocked = || found(&[("Clave", true)]);
        let d = Daemon::new(fake([blocked(), blocked(), blocked()])).await;
        let (mut c, wf) = secured(&d, 2).await;
        let attention = wf.attention().unwrap();
        let expected = (AttentionKind::Review, step_id("security"));
        assert_eq!((attention.kind, attention.node), expected);
        assert_eq!(*trouble(&wf), Problem::StillBlocked { count: 1, fixes: 2 });
        assert_eq!(node(&wf, "gate").status, NodeStatus::Queued, "no sigue por su cuenta");
        let second = d.fake.prompt("wf1-security-1-f2");
        assert!(second.contains("Previous attempts") && second.contains("resumen de f1"));
        c.call(Command::ReadDiff { run: WF.into(), step: step("security") }).await.unwrap();
        let commit = node(&wf, "security").commit.clone().unwrap();
        assert_eq!(*d.fake.diffs.borrow(), [("base".into(), commit)], "se ve todo el trabajo");

        c.call(go_on(&wf, "security")).await.unwrap();
        let wf = c.until_node("gate", NodeStatus::Checkpoint).await;
        assert_eq!(names(verdict(&wf)), [("Clave", true)], "la aprobación sabe qué queda");
        assert!(verdict(&wf).trouble.is_some());
    });
}

#[test]
fn a_review_that_does_not_end_well_never_passes() {
    let mut cut = found(&[]);
    cut.as_mut().unwrap().whole = false;
    let cases = [
        (Err(Trouble::Missing), "No se encuentra Stardome"),
        (Err(Trouble::OtherFormat), "no se entiende con Stardust"),
        (Err(Trouble::Failed("tarda demasiado".into())), "tarda demasiado"),
        (cut, "no ha podido revisarlo todo"),
    ];
    for (answer, why) in cases {
        local(async {
            let d = Daemon::new(fake([answer])).await;
            let (mut c, wf) = secured(&d, 3).await;
            assert_eq!(wf.attention().unwrap().node, step_id("security"), "{why}");
            assert!(said(verdict(&wf).trouble.as_ref().unwrap()).contains(why), "{why}");
            assert!(after_check(&d).is_empty(), "sin avisos no hay nada que pedir");
            c.call(retry("security")).await.unwrap();
            let wf = c.until_node("gate", NodeStatus::Checkpoint).await;
            assert_eq!(*verdict(&wf), Verdict::default(), "la repetición ha ido bien");
        });
    }
}

#[test]
fn a_fix_that_changes_nothing_is_told_with_its_reason() {
    local(async {
        let fake = Fake { idle_fix: Cell::new(true), ..fake([found(&[("Clave", true)])]) };
        let d = Daemon::new(fake).await;
        let (_, wf) = secured(&d, 3).await;
        let expected = Problem::FixSettled { round: 1, reason: "resumen de f1".into() };
        assert_eq!((trouble(&wf), names(verdict(&wf))), (&expected, vec![("Clave", true)]));
        assert_eq!(after_check(&d), ["wf1-security-1-f1"]);
    });
}

#[test]
fn a_fix_that_fails_keeps_what_was_found_and_the_fixes_before_it() {
    local(async {
        let first = found(&[("Clave", true), ("Permiso", true)]);
        let left = || found(&[("Permiso", true)]);
        let d = Daemon::new(fake([first, left(), left(), found(&[])])).await;
        let limit = Problem::UsageLimit { tool: Tool::Codex };
        *d.fake.broken_fix.borrow_mut() = Some(("f2".into(), limit.clone()));
        let (mut c, wf) = secured(&d, 3).await;
        let security = node(&wf, "security");
        let expected = [Problem::FixFailed { round: 2 }, limit];
        assert_eq!(verdict(&wf).trouble.as_ref().unwrap().0, expected);
        assert_eq!(names(verdict(&wf)), [("Permiso", true)], "se vuelve a mirar lo que cambió");
        assert_eq!((security.status, &security.error), (NodeStatus::Checkpoint, &None));
        let commit = security.commit.clone().expect("lo arreglado se guarda");
        assert!(security.summary.contains("resumen de f1"));

        c.call(retry("security")).await.unwrap();
        let wf = c.until_node("gate", NodeStatus::Checkpoint).await;
        let runs = after_check(&d);
        assert_eq!(
            runs.last().unwrap(),
            "wf1-security-2-c1",
            "se comprueba y no se empieza de cero"
        );
        assert_eq!(
            d.fake.worktrees.borrow().iter().rfind(|one| one.2.ends_with("/security")).unwrap().3,
            commit
        );
        let security = node(&wf, "security");
        assert_eq!((verdict(&wf), security.is_unresolved()), (&Verdict::default(), false));
        assert!(security.summary.contains("resumen de f1"), "{}", security.summary);
    });
}

#[test]
fn after_a_failed_fix_the_person_can_go_on_or_reject() {
    for goes_on in [true, false] {
        local(async {
            let fake = Fake { idle_fix: Cell::new(true), ..fake([found(&[("Clave", true)])]) };
            *fake.broken_fix.borrow_mut() = Some(("f1".into(), Problem::AgentClosed));
            let d = Daemon::new(fake).await;
            let (mut c, wf) = secured(&d, 3).await;
            assert_eq!(names(verdict(&wf)), [("Clave", true)]);
            assert_eq!(d.fake.reviewed.borrow().len(), 1, "nada ha cambiado");
            if goes_on {
                c.call(go_on(&wf, "security")).await.unwrap();
                let wf = c.until_node("gate", NodeStatus::Checkpoint).await;
                assert!(node(&wf, "security").is_unresolved(), "no parece limpia");
                assert_eq!(names(verdict(&wf)), [("Clave", true)]);
                return;
            }
            let (step, need) = (step("security"), node(&wf, "security").need_id());
            c.call(order(Order::Reject { step, need, reason: "no".into() })).await.unwrap();
            let wf = c.until_node("security", NodeStatus::Failed).await;
            assert!(!node(&wf, "security").is_unresolved());
        });
    }
}

#[test]
fn what_each_fix_was_asked_can_be_read() {
    local(async {
        let mut d = Daemon::new(fake([found(&[("Clave", true)]), found(&[])])).await;
        let (mut c, wf) = secured(&d, 3).await;
        let asked = |calls: Vec<ToolCall>| {
            let mut asked =
                calls.into_iter().map(|call| call.asked).filter(|text| !text.is_empty());
            (asked.next(), asked.next())
        };
        let expected = (Some(d.fake.prompt("wf1-security-1-f1")), None);
        assert_eq!(asked(c.tools("security").await), expected);
        let sent = serde_json::to_string(&stardust_core::run::Outline::from(&wf)).unwrap();
        assert!(!sent.contains("Do not silence"), "solo viaja cuando se abre la fase");
        d.restart().await;
        assert_eq!(asked(d.client().await.tools("security").await), expected);
    });
}

#[test]
fn a_cancelled_review_is_stopped_and_not_failed() {
    local(async {
        let fake = Fake { slow_review: Cell::new(true), ..Fake::default() };
        let d = Daemon::new(fake).await;
        let mut c = d.client().await;
        c.create(d.fixing(1)).await;
        c.call(secure(Some(1))).await.unwrap();
        c.until_node("security", NodeStatus::Running).await;
        c.call(order(Order::Cancel)).await.unwrap();
        c.until_node("security", NodeStatus::Failed).await;
        let calls = c.tools("security").await;
        assert!(calls[0].stopped() && calls.len() == 1, "{calls:?}");
    });
}

#[test]
fn only_reviewing_asks_for_no_fix() {
    local(async {
        let d = Daemon::new(fake([found(&[("Clave", true)])])).await;
        let (_, wf) = secured(&d, 0).await;
        assert_eq!(*trouble(&wf), Problem::StillBlocked { count: 1, fixes: 0 });
        assert!(after_check(&d).is_empty());
    });
}

#[test]
fn a_waiting_approval_goes_back_and_a_broken_check_is_not_delivered() {
    local(async {
        let blocked = || found(&[("Clave", true)]);
        let d = Daemon::new(fake([blocked(), blocked(), found(&[])])).await;
        let mut c = d.client().await;
        c.create(d.fixing(3)).await;
        let wf = c.until_status(JobStatus::Checkpoint).await;
        let old = node(&wf, "gate").commit.clone().unwrap();
        d.fake.commands_fail.set(9);
        c.call(secure(Some(1))).await.unwrap();
        assert!(c.call(approve(&old)).await.is_err(), "ya no espera aprobación");
        let wf = c.until_node("security", NodeStatus::Checkpoint).await;
        assert!(matches!(trouble(&wf), Problem::CommandEnded { fixes: 1, .. }), "{wf:?}");
        assert_eq!(names(verdict(&wf)), [("Clave", true)]);
        assert_eq!(node(&wf, "gate").status, NodeStatus::Queued, "no sigue por su cuenta");
        assert!(c.call(secure(None)).await.unwrap_err().contains("ya ha empezado"));

        d.fake.commands_fail.set(1);
        c.call(secure(Some(3))).await.unwrap();
        c.call(retry("security")).await.unwrap();
        c.until_node("gate", NodeStatus::Checkpoint).await;
        let runs = after_check(&d);
        let expected = ["c1", "f1", "c2"].map(|run| format!("wf1-security-2-{run}"));
        assert_eq!(runs[2..], expected, "la comprobación rota también se corrige");
    });
}

#[test]
fn a_restart_in_the_middle_of_a_review_does_not_take_it_for_good() {
    local(async {
        let fake = Fake { slow_review: Cell::new(true), ..Fake::default() };
        let mut d = Daemon::new(fake).await;
        let mut c = d.client().await;
        c.create(d.fixing(1)).await;
        c.call(secure(Some(1))).await.unwrap();
        c.until_node("security", NodeStatus::Running).await;
        d.restart().await;
        let mut c = d.client().await;
        let wf = c.job().await;
        let security = node(&wf, "security");
        assert_eq!((security.status, &security.verdict), (NodeStatus::Failed, &None));
        assert_eq!(security.error, Some(Problem::Interrupted.into()));
        assert_eq!(node(&wf, "gate").status, NodeStatus::Queued);
        d.fake.slow_review.set(false);
        c.call(retry("security")).await.unwrap();
        c.until_node("gate", NodeStatus::Checkpoint).await;
    });
}

#[test]
fn what_is_pending_survives_a_restart_and_reaches_the_pull_request() {
    local(async {
        let mut d = Daemon::new(fake([found(&[("Clave <b>", true)])])).await;
        let mut c = d.client().await;
        c.create(d.job(DeliveryKind::PullRequest)).await;
        c.call(secure(Some(0))).await.unwrap();
        let wf = c.until_node("security", NodeStatus::Checkpoint).await;
        d.restart().await;
        let mut c = d.client().await;
        assert_eq!(verdict(&c.job().await), verdict(&wf));
        c.call(go_on(&wf, "security")).await.unwrap();
        let wf = c.until_node("approval", NodeStatus::Checkpoint).await;
        c.call(go_on(&wf, "approval")).await.unwrap();
        let body = d.fake.pull_requests.borrow()[0][4].clone();
        assert!(body.contains("## Security") && body.contains("a person decided to go on"));
        assert!(body.contains("src/a.rs:3 (blocks): Clave &lt;b>: sobre Clave"), "{body}");
        assert!(c.call(secure(Some(1))).await.is_err(), "ya está entregado");
    });
}

#[test]
fn a_job_without_the_phase_never_calls_stardome() {
    local(async {
        let d = Daemon::new(fake([Err(Trouble::Missing)])).await;
        let mut c = d.client().await;
        d.fake.hold.borrow_mut().insert("plan".into());
        c.create(d.spec()).await;
        c.call(secure(Some(2))).await.unwrap();
        assert_eq!(c.job().await.nodes.len(), 5);
        c.call(secure(None)).await.unwrap();
        d.fake.hold.borrow_mut().clear();
        d.fake.release.notify_one();
        let wf = c.until_status(JobStatus::Checkpoint).await;
        assert_eq!((wf.security(), wf.nodes.len()), (None, 4));
        assert!(d.fake.reviewed.borrow().is_empty());
    });
}

async fn general(c: &mut Client, security: SecurityDefault) -> Result<Reply, String> {
    c.call(Command::SetSecurityDefault { security }).await
}

async fn chosen(c: &mut Client, security: Option<SecurityDefault>) {
    let project = c.projects().await[0].id;
    let defaults = ProjectDefaults { security, ..ProjectDefaults::default() };
    let update = Command::UpdateProject { project, name: "Pagos".into(), defaults };
    c.call(update).await.unwrap();
}

async fn limits(c: &mut Client) -> Vec<Option<u8>> {
    let Ok(Reply::State { runs, .. }) = c.call(Command::Subscribe).await else { panic!() };
    let limit = |job: &Job| Some(job.security()?.spec.kind.fix()?.max_attempts);
    jobs(runs).iter().map(limit).collect()
}

#[test]
fn a_new_job_gets_the_phase_that_was_left_on() {
    local(async {
        let mut d = Daemon::new(fake([])).await;
        d.fake.hold.borrow_mut().insert("plan".into());
        let mut c = d.client().await;
        c.create(d.fixing(3)).await;
        assert_eq!(limits(&mut c).await, [None], "viene apagada");

        assert!(general(&mut c, UpTo(6)).await.is_err());
        general(&mut c, UpTo(2)).await.unwrap();
        assert_eq!(limits(&mut c).await, [None], "los que ya existen no cambian");
        c.create(d.fixing(3)).await;
        assert_eq!(limits(&mut c).await, [None, Some(2)]);

        let repo = d.dir.path().join("repo");
        c.call(Command::CreateProject { name: "Pagos".into(), repo }).await.unwrap();
        for (choice, expected) in [(None, Some(2)), (Some(Off), None), (Some(UpTo(0)), Some(0))] {
            chosen(&mut c, choice).await;
            c.create(d.fixing(3)).await;
            assert_eq!(limits(&mut c).await.last(), Some(&expected), "{choice:?}");
        }

        d.restart().await;
        let mut c = d.client().await;
        let Ok(Reply::State { security, projects, .. }) = c.call(Command::Subscribe).await else {
            panic!()
        };
        assert_eq!((security, projects[0].defaults.security), (UpTo(2), Some(UpTo(0))));
        assert_eq!(limits(&mut c).await, [None, Some(2), Some(2), None, Some(0)]);
    });
}

#[test]
fn the_phase_by_default_can_be_changed_and_asks_if_stardome_is_missing() {
    local(async {
        let d = Daemon::new(fake([Err(Trouble::Missing)])).await;
        let mut c = d.client().await;
        general(&mut c, UpTo(3)).await.unwrap();
        d.fake.hold.borrow_mut().insert("plan".into());
        c.create(d.fixing(3)).await;
        c.call(secure(None)).await.unwrap();
        assert_eq!(limits(&mut c).await, [None]);
        c.call(secure(Some(1))).await.unwrap();
        assert_eq!(limits(&mut c).await, [Some(1)]);
        d.fake.hold.borrow_mut().clear();
        d.fake.release.notify_one();
        let wf = c.until_node("security", NodeStatus::Checkpoint).await;
        assert_eq!(*trouble(&wf), Problem::NoStardome);
        assert_eq!(node(&wf, "gate").status, NodeStatus::Queued);
    });
}

#[test]
fn a_job_with_its_own_phase_or_no_approval_is_left_as_it_is() {
    local(async {
        let d = Daemon::new(fake([])).await;
        let mut c = d.client().await;
        general(&mut c, UpTo(3)).await.unwrap();
        d.fake.hold.borrow_mut().insert("plan".into());
        let mut own = Job::new(WF, d.fixing(3), 0).unwrap();
        own.secure(Some(1)).unwrap();
        let nodes = own.nodes.iter().map(|node| node.spec.clone()).collect();
        let name = own.spec.name.clone();
        let workflow = Workflow { name, nodes, edges: own.spec.edges };
        c.create(JobSpec { workflow, ..d.fixing(3) }).await;
        assert_eq!(limits(&mut c).await, [Some(1)]);

        let mut open = d.fixing(3);
        open.workflow.nodes.retain(|node| node.id.as_str() != "gate");
        open.workflow.edges.retain(|edge| edge.to.as_str() != "gate");
        c.create(open).await;
        assert_eq!(limits(&mut c).await, [Some(1), None]);
        let Ok(Reply::State { events, .. }) = c.call(Command::Subscribe).await else { panic!() };
        let told = Notice::Failed(Problem::NoFinalApproval.into());
        assert!(events.iter().any(|event| event.notice == told), "se dice por qué no la tiene");
    });
}
