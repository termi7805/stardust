use super::*;
use crate::{
    Attachment, Backend, DiffStat, Engine, Notice, ToolCall, ToolEnd, ToolKind, WorktreeId,
};

const ALL: Abilities = Abilities {
    say: true,
    interrupt: true,
    answer: true,
    approve: true,
    decide: true,
    retry: true,
    cancel: true,
};

fn id(s: &str) -> Id {
    s.try_into().unwrap()
}

fn workflow() -> Run {
    Run::new(RunId::Workflow(JobId(1)), None, "Demo".into(), ALL, 0).unwrap()
}

fn external() -> Run {
    Run::new(RunId::External(1), Some("ci".into()), "Demo".into(), ALL, 0).unwrap()
}

fn info(step: &str, kind: StepKind) -> StepInfo {
    let (id, name) = (id(step), step.into());
    StepInfo { id, parent: None, name, kind, engine: None, worktree: None }
}

fn step(step: &str) -> Report {
    Report::Step { step: info(step, StepKind::Agent) }
}

fn child(step: &str, parent: &str, attempt: u32) -> Report {
    let parent = Some(Parent { step: id(parent), attempt });
    Report::Step { step: StepInfo { parent, ..info(step, StepKind::Agent) } }
}

fn link(from: &str, to: &str) -> Report {
    Report::Link { link: Link { from: id(from), to: id(to), label: String::new() } }
}

fn queued(step: &str, attempt: u32) -> Report {
    Report::Queued { step: id(step), attempt }
}

fn started(step: &str, attempt: u32, at: u64) -> Report {
    Report::Started { step: id(step), attempt, at }
}

fn ended(step: &str, attempt: u32, at: u64, outcome: Outcome) -> Report {
    let (step, result) = (id(step), format!("fin {attempt}"));
    Report::Ended { step, attempt, at, outcome, error: None, result }
}

fn spent(step: &str, attempt: u32, tokens: Option<u64>, cost_usd: Option<f64>) -> Report {
    let step = id(step);
    Report::Progress { step, attempt, model: None, tokens, cost_usd, log_lines: None }
}

fn write(step: &str, attempt: u32, write: Write) -> Report {
    Report::Write { step: id(step), attempt, write }
}

fn entry(step: &str, attempt: u32, position: u64, name: &str, change: Change) -> Report {
    write(step, attempt, Write::Entry { position, id: id(name), change })
}

fn says(step: &str, attempt: u32, position: u64, text: &str) -> Report {
    let content = Content::Agent { text: text.into() };
    entry(step, attempt, position, &format!("e{position}"), Change::Add { content })
}

fn more(step: &str, attempt: u32, position: u64, offset: u64, text: &str) -> Report {
    let change = Change::Text { offset, text: text.into() };
    entry(step, attempt, position, &format!("e{position}"), change)
}

fn tool(step: &str, attempt: u32, position: u64) -> Report {
    let (tool, detail) = ("Bash".into(), "ls".into());
    let content = Content::Tool(ToolCall {
        kind: ToolKind::Run,
        tool,
        detail,
        started_at: Some(5),
        ended: None,
        ..ToolCall::default()
    });
    entry(step, attempt, position, &format!("e{position}"), Change::Add { content })
}

fn need(step: &str, attempt: u32, name: &str, ask: Ask) -> Report {
    let need = Need { id: id(name), at: 3, ask, settled: false };
    Report::Need { step: id(step), attempt, need }
}

fn questions() -> Ask {
    Ask::Questions { questions: vec!["¿A o B?".into()] }
}

fn all(run: &mut Run, reports: impl IntoIterator<Item = Report>) {
    for report in reports {
        let shown = format!("{report:?}");
        assert!(run.apply(report).unwrap_or_else(|e| panic!("{e}: {shown}")).changed(), "{shown}");
    }
}

fn refuses(run: &mut Run, report: Report, why: Rejected) {
    let before = run.clone();
    assert_eq!(run.apply(report.clone()), Err(why), "{report:?}");
    assert_eq!(*run, before, "{report:?}");
}

fn ignores(run: &mut Run, report: Report) {
    let before = run.clone();
    assert_eq!(run.apply(report.clone()), Ok(Applied::NOTHING), "{report:?}");
    assert_eq!(*run, before, "{report:?}");
}

fn transcript<'a>(run: &'a Run, step: &str, attempt: usize) -> &'a Transcript {
    run.step(&id(step)).unwrap().attempts[attempt - 1].transcript().unwrap()
}

fn text(run: &Run, step: &str, attempt: usize) -> String {
    let text = |e: &Entry| match &e.content {
        Content::Agent { text } => Some(text.clone()),
        _ => None,
    };
    transcript(run, step, attempt).entries.iter().filter_map(text).collect()
}

fn whole_life() -> Vec<Report> {
    let turn = |turn, at| write("work", 1, Write::TurnStarted { turn, at });
    let turned = |turn, at| {
        let (outcome, cost_usd) = (Outcome::Done, Some(0.1));
        write("work", 1, Write::TurnEnded { turn, at, outcome, cost_usd })
    };
    let (commit, diff) = ("abc123".to_owned(), DiffStat::default());
    let end = ToolEnd::new(Some(9), false);
    vec![
        step("work"),
        step("gate"),
        step("spare"),
        link("work", "gate"),
        started("work", 1, 1),
        turn(1, 1),
        says("work", 1, 0, "ho"),
        more("work", 1, 0, 2, "la"),
        tool("work", 1, 1),
        child("e1", "work", 1),
        started("e1", 1, 5),
        says("e1", 1, 0, "miro"),
        ended("e1", 1, 8, Outcome::Done),
        entry("work", 1, 1, "e1", Change::ToolEnded { end }),
        spent("work", 1, Some(10), Some(0.1)),
        turned(1, 10),
        turn(2, 11),
        need("work", 1, "ask", questions()),
        Report::Settled { step: id("work"), attempt: 1, need: id("ask") },
        turned(2, 12),
        ended("work", 1, 13, Outcome::Failed),
        queued("work", 2),
        started("work", 2, 20),
        says("work", 2, 0, "otra vez"),
        ended("work", 2, 21, Outcome::Done),
        started("gate", 1, 22),
        Report::Changes {
            step: id("gate"),
            attempt: 1,
            changes: Changes { commit: commit.clone(), diff },
        },
        need("gate", 1, "approval", Ask::Approve { commit: Some(commit) }),
        ended("gate", 1, 30, Outcome::Done),
        ended("spare", 1, 31, Outcome::Skipped),
        Report::Closed { at: 32 },
    ]
}

#[test]
fn a_repeated_report_changes_nothing() {
    let mut run = workflow();
    for report in whole_life() {
        all(&mut run, [report.clone()]);
        ignores(&mut run, report);
    }
    assert_eq!(run.status(), Status::Ended(Outcome::Done));
}

#[test]
fn starting_over_after_a_lost_connection_changes_nothing() {
    let (mut run, reports) = (workflow(), whole_life());
    for (i, report) in reports.iter().enumerate() {
        all(&mut run, [report.clone()]);
        let before = run.clone();
        for old in &reports[..=i] {
            match run.apply(old.clone()) {
                Ok(applied) => assert!(!applied.changed(), "{old:?}"),
                Err(e) => assert_eq!(e, Rejected::OldAttempt, "{old:?}"),
            }
        }
        assert_eq!(run, before);
    }
}

#[test]
fn text_in_pieces_is_never_repeated_nor_lost() {
    let mut run = workflow();
    all(&mut run, [step("a"), started("a", 1, 1), says("a", 1, 0, ""), more("a", 1, 0, 0, "añ")]);
    ignores(&mut run, more("a", 1, 0, 1, "ñ"));
    ignores(&mut run, more("a", 1, 0, 0, ""));
    refuses(&mut run, more("a", 1, 0, 4, "o"), Rejected::Gap { expected: 3 });
    refuses(&mut run, more("a", 1, 0, u64::MAX, "o"), Rejected::Gap { expected: 3 });
    refuses(&mut run, more("a", 1, 0, 0, "otro"), Rejected::Conflict);
    refuses(&mut run, more("a", 1, 0, 2, "o"), Rejected::Conflict);
    all(&mut run, [more("a", 1, 0, 1, "ño nuevo")]);
    assert_eq!(text(&run, "a", 1), "año nuevo");

    refuses(&mut run, says("a", 1, 2, "x"), Rejected::Gap { expected: 1 });
    refuses(&mut run, more("a", 1, 1, 0, "x"), Rejected::Gap { expected: 1 });
    let add = |name: &str, position| {
        let content = Content::Agent { text: "x".into() };
        entry("a", 1, position, name, Change::Add { content })
    };
    refuses(&mut run, add("otro", 0), Rejected::Conflict);
    refuses(&mut run, add("e0", 1), Rejected::Conflict);
}

#[test]
fn a_late_report_never_touches_the_new_attempt() {
    let mut run = workflow();
    let model = |attempt, model: &str| {
        let (step, model) = (id("a"), Some(model.into()));
        Report::Progress { step, attempt, model, tokens: None, cost_usd: None, log_lines: Some(3) }
    };
    all(
        &mut run,
        [
            step("a"),
            started("a", 1, 10),
            model(1, "opus"),
            says("a", 1, 0, "uno"),
            spent("a", 1, Some(100), Some(0.25)),
            ended("a", 1, 20, Outcome::Failed),
        ],
    );
    refuses(&mut run, says("a", 1, 1, "tarde"), Rejected::Ended);
    refuses(&mut run, spent("a", 1, Some(500), None), Rejected::Ended);
    refuses(&mut run, says("a", 2, 0, "pronto"), Rejected::NotStarted);
    all(&mut run, [queued("a", 2)]);
    assert_eq!(run.status(), Status::Pending);
    all(&mut run, [started("a", 2, 30), says("a", 2, 0, "dos"), spent("a", 2, None, Some(0.5))]);
    for late in [
        started("a", 1, 1),
        says("a", 1, 1, "tarde"),
        spent("a", 1, Some(900), Some(9.)),
        ended("a", 1, 40, Outcome::Done),
        need("a", 1, "q", questions()),
        child("hijo", "a", 1),
    ] {
        refuses(&mut run, late, Rejected::OldAttempt);
    }
    refuses(&mut run, started("a", 3, 40), Rejected::StillOpen);
    refuses(&mut run, started("a", 4, 40), Rejected::Gap { expected: 3 });

    let a = run.step(&id("a")).unwrap();
    let old = &a.attempts[0];
    assert_eq!((old.started_at, old.ended.as_ref().unwrap().at), (Some(10), 20));
    assert_eq!((old.model.as_deref(), old.log_lines), (Some("opus"), 3));
    assert_eq!((a.tokens(), a.cost_usd()), (Some(100), Some(0.75)));
    assert_eq!((text(&run, "a", 1), text(&run, "a", 2)), ("uno".into(), "dos".into()));
    assert_eq!(transcript(&run, "a", 1).result.as_deref(), Some("fin 1"));
}

#[test]
fn unknown_is_not_zero() {
    let mut run = workflow();
    all(&mut run, [step("a"), started("a", 1, 1)]);
    assert_eq!((run.tokens(), run.cost_usd()), (None, None));
    assert_eq!(run.steps()[0].current().unwrap().model, None);
    all(&mut run, [spent("a", 1, Some(0), None)]);
    assert_eq!((run.tokens(), run.cost_usd()), (Some(0), None));
    all(&mut run, [spent("a", 1, Some(7), Some(0.5))]);
    ignores(&mut run, spent("a", 1, Some(3), Some(0.1)));
    for cost in [f64::NAN, f64::INFINITY, -1.] {
        refuses(&mut run, spent("a", 1, None, Some(cost)), Rejected::BadAmount);
    }
}

#[test]
fn a_session_is_one_step_that_keeps_its_turns() {
    let mut run =
        Run::new(RunId::Session(SessionId(1)), None, "Hola".into(), Abilities::default(), 0)
            .unwrap();
    let engine = Some(Engine::new(Backend::Claude, Some("opus")));
    let chat = |engine| StepInfo {
        engine,
        worktree: Some(WorktreeId(3)),
        ..info("chat", StepKind::Agent)
    };
    let turn = |turn, at| write("chat", 1, Write::TurnStarted { turn, at });
    let turned =
        |turn, outcome| write("chat", 1, Write::TurnEnded { turn, at: 9, outcome, cost_usd: None });
    let files = vec![Attachment { name: "a.png".into(), path: "a.png".into(), bytes: 3 }];
    let person = Content::Person { text: "mira".into(), files: files.clone() };
    let note = Content::Note { notice: Notice::TurnStopped };
    let model = Report::Progress {
        step: id("chat"),
        attempt: 1,
        model: Some("claude-opus".into()),
        tokens: None,
        cost_usd: None,
        log_lines: None,
    };
    all(&mut run, [Report::Step { step: chat(engine) }]);
    refuses(&mut run, turn(1, 1), Rejected::NotStarted);
    all(
        &mut run,
        [
            started("chat", 1, 1),
            turn(1, 1),
            entry("chat", 1, 0, "p", Change::Add { content: person }),
            model,
            tool("chat", 1, 1),
        ],
    );
    assert_eq!(run.status(), Status::Working);
    refuses(&mut run, turn(2, 2), Rejected::StillOpen);
    refuses(&mut run, turned(2, Outcome::Done), Rejected::Gap { expected: 1 });
    refuses(&mut run, turned(1, Outcome::Skipped), Rejected::Conflict);
    all(&mut run, [turned(1, Outcome::Limit)]);
    assert_eq!(run.status(), Status::Ended(Outcome::Limit));
    all(&mut run, [entry("chat", 1, 2, "n", Change::Add { content: note }), turn(2, 20)]);
    refuses(&mut run, turn(4, 30), Rejected::Gap { expected: 3 });
    ignores(&mut run, turned(1, Outcome::Done));
    assert_eq!((run.status(), run.steps().len()), (Status::Working, 1));

    let chat_now = transcript(&run, "chat", 1);
    let firsts: Vec<_> = chat_now.turns.iter().map(|t| (t.number, t.first)).collect();
    assert_eq!(firsts, [(1, 0), (2, 3)]);
    assert!(
        matches!(&chat_now.entries[0].content, Content::Person { files: f, .. } if *f == files)
    );
    let stopped = Some(ToolEnd::new(Some(9), true));
    assert!(matches!(&chat_now.entries[1].content, Content::Tool(call) if call.ended == stopped));

    let other = Some(Engine::new(Backend::Codex, None));
    all(&mut run, [Report::Step { step: chat(other) }]);
    assert_eq!(run.steps()[0].current().unwrap().model, None);
}

#[test]
fn steps_appear_on_the_way_and_close_with_their_parent() {
    let mut run = workflow();
    refuses(&mut run, child("fix", "gate", 1), Rejected::UnknownStep(id("gate")));
    let command = Report::Step { step: info("gate", StepKind::Command) };
    all(&mut run, [command, child("fix", "gate", 1)]);
    refuses(&mut run, started("fix", 1, 1), Rejected::NotStarted);
    all(
        &mut run,
        [
            started("gate", 1, 1),
            started("fix", 1, 2),
            tool("fix", 1, 0),
            child("sub", "fix", 1),
            child("done", "gate", 1),
            started("done", 1, 3),
            ended("done", 1, 4, Outcome::Failed),
        ],
    );
    refuses(&mut run, child("x", "gate", 2), Rejected::Gap { expected: 1 });
    refuses(&mut run, child("fix", "done", 1), Rejected::Conflict);
    refuses(&mut run, child("x", "done", 1), Rejected::Ended);
    assert_eq!(run.status(), Status::Working, "un hijo fallido no hace fallar la ejecución");

    let applied = run.apply(ended("gate", 1, 9, Outcome::Done)).unwrap();
    let closed: Vec<_> = applied.writes.iter().map(|w| w.step.as_str()).collect();
    assert_eq!(closed, ["gate", "fix", "sub"]);
    let status = |run: &Run, step: &str| run.step(&id(step)).unwrap().status();
    assert_eq!(status(&run, "fix"), Status::Ended(Outcome::Stopped));
    assert_eq!(status(&run, "sub"), Status::Ended(Outcome::Skipped));
    assert_eq!(status(&run, "done"), Status::Ended(Outcome::Failed));

    refuses(&mut run, started("fix", 2, 10), Rejected::Ended);
    all(&mut run, [started("gate", 2, 11), child("fix-2", "gate", 2)]);
    refuses(&mut run, started("fix", 2, 12), Rejected::OldAttempt);
}

#[test]
fn a_step_can_be_skipped_and_recovered() {
    let mut run = workflow();
    all(&mut run, [step("a"), ended("a", 1, 5, Outcome::Skipped)]);
    assert_eq!(run.status(), Status::Ended(Outcome::Skipped));
    refuses(&mut run, started("a", 1, 6), Rejected::Ended);
    refuses(&mut run, ended("a", 2, 6, Outcome::Done), Rejected::NotStarted);
    all(&mut run, [started("a", 2, 6)]);
    refuses(&mut run, ended("a", 2, 7, Outcome::Skipped), Rejected::Conflict);
    all(&mut run, [ended("a", 2, 2, Outcome::Done)]);
    assert_eq!(run.steps()[0].current().unwrap().ended.as_ref().unwrap().at, 6);
}

#[test]
fn links_and_parents_never_make_a_loop() {
    let mut run = workflow();
    all(&mut run, [step("a"), step("b"), step("c"), link("a", "b"), link("b", "c")]);
    refuses(&mut run, link("c", "a"), Rejected::Cycle);
    refuses(&mut run, link("a", "a"), Rejected::Cycle);
    refuses(&mut run, link("a", "z"), Rejected::UnknownStep(id("z")));
    refuses(&mut run, child("z", "z", 1), Rejected::UnknownStep(id("z")));
    all(&mut run, [child("d", "c", 1), child("e", "d", 1)]);
    refuses(&mut run, link("e", "c"), Rejected::Cycle);
    refuses(&mut run, child("c", "e", 1), Rejected::Conflict);
    let named = Link { from: id("a"), to: id("b"), label: "sí".into() };
    refuses(&mut run, Report::Link { link: named }, Rejected::Conflict);

    for (new, parent) in [("f", "e"), ("g", "f"), ("h", "g"), ("i", "h"), ("j", "i")] {
        all(&mut run, [child(new, parent, 1)]);
    }
    refuses(&mut run, child("k", "j", 1), Rejected::TooMany { max: MAX_DEPTH as u32 });
}

#[test]
fn nothing_changes_after_closing() {
    let mut run = workflow();
    all(&mut run, [step("a"), step("b"), started("a", 1, 1), says("a", 1, 0, "hola")]);
    all(&mut run, [Report::Closed { at: 5 }]);
    let status = |step: &str| run.step(&id(step)).unwrap().status();
    assert_eq!(status("a"), Status::Ended(Outcome::Stopped));
    assert_eq!(status("b"), Status::Ended(Outcome::Skipped));
    let renamed = StepInfo { name: "otro".into(), ..info("a", StepKind::Agent) };
    for report in [
        step("c"),
        link("a", "b"),
        queued("a", 2),
        started("a", 2, 6),
        says("a", 1, 1, "x"),
        more("a", 1, 0, 4, "x"),
        spent("a", 1, Some(1), None),
        need("a", 1, "q", questions()),
        Report::Step { step: renamed },
    ] {
        refuses(&mut run, report, Rejected::Closed);
    }
    ignores(&mut run, more("a", 1, 0, 0, "hola"));
    ignores(&mut run, Report::Closed { at: 9 });
    all(&mut run, [Report::Archived { archived: true }, Report::Title { title: "Fin".into() }]);
    assert!(run.archived() && run.title() == "Fin");
}

#[test]
fn an_answer_says_what_it_answers() {
    let mut run = workflow();
    let approve = |need: &str, commit: &str| Order::Approve {
        step: id("gate"),
        need: id(need),
        commit: Some(commit.into()),
    };
    let ask = || Ask::Approve { commit: Some("abc".into()) };
    all(&mut run, [step("gate"), step("plan"), started("gate", 1, 1), started("plan", 1, 1)]);
    refuses(
        &mut run,
        need("gate", 1, "x", Ask::Questions { questions: vec![] }),
        Rejected::BadText,
    );
    all(&mut run, [need("gate", 1, "ok", ask()), need("plan", 1, "q", questions())]);
    assert_eq!((run.status(), run.needs().count()), (Status::Waiting, 2));

    assert_eq!(run.accepts(&approve("ok", "abc")), Ok(()));
    assert_eq!(run.accepts(&approve("ok", "def")), Err(Refused::CommitChanged));
    assert_eq!(run.accepts(&approve("q", "abc")), Err(Refused::NotWaiting));
    let answer =
        |step: &str, need: &str| Order::Answer { step: id(step), need: id(need), text: "A".into() };
    assert_eq!(run.accepts(&answer("plan", "q")), Ok(()));
    assert_eq!(run.accepts(&answer("gate", "ok")), Err(Refused::NotWaiting));
    assert_eq!(run.accepts(&answer("z", "q")), Err(Refused::UnknownStep(id("z"))));

    let settled = |need: &str| Report::Settled { step: id("plan"), attempt: 1, need: id(need) };
    refuses(&mut run, settled("z"), Rejected::UnknownNeed(id("z")));
    all(&mut run, [settled("q")]);
    ignores(&mut run, need("plan", 1, "q", questions()));
    assert_eq!(run.accepts(&answer("plan", "q")), Err(Refused::NotWaiting));

    all(&mut run, [ended("gate", 1, 5, Outcome::Failed), started("gate", 2, 6)]);
    assert_eq!(run.accepts(&approve("ok", "abc")), Err(Refused::NotWaiting));
    refuses(&mut run, need("gate", 2, "ok", ask()), Rejected::Conflict);
    all(&mut run, [need("gate", 2, "ok-2", ask())]);
}

#[test]
fn only_what_a_run_admits_can_be_ordered() {
    let mut run = external();
    let retry = Order::Retry { step: id("a") };
    let interrupt = Order::Interrupt { step: id("a") };
    all(&mut run, [step("a")]);
    assert_eq!(run.accepts(&interrupt), Err(Refused::NotWorking));
    all(&mut run, [started("a", 1, 1)]);
    assert_eq!(run.accepts(&interrupt), Ok(()));
    assert_eq!(run.accepts(&retry), Err(Refused::StillWorking));
    all(&mut run, [ended("a", 1, 2, Outcome::Failed)]);
    assert_eq!(run.accepts(&retry), Ok(()));
    all(&mut run, [Report::Disconnected]);
    assert_eq!(run.accepts(&Order::Cancel), Err(Refused::Disconnected));
    assert_eq!(run.status(), Status::Ended(Outcome::Failed));
    all(&mut run, [Report::Connected { can: Abilities { cancel: true, ..Abilities::default() } }]);
    assert_eq!(run.accepts(&retry), Err(Refused::Unsupported));
    all(&mut run, [Report::Closed { at: 3 }]);
    assert_eq!(run.accepts(&Order::Cancel), Err(Refused::Closed));
}

#[test]
fn only_an_agent_that_can_go_on_is_spoken_to() {
    let say = |step: &str| Order::Say { step: id(step), text: "a".into(), files: vec![] };
    let mut run = workflow();
    let command = Report::Step { step: info("check", StepKind::Command) };
    let gate = Report::Step { step: info("gate", StepKind::Gate) };
    let turn = Write::TurnEnded { turn: 1, at: 3, outcome: Outcome::Done, cost_usd: None };
    all(&mut run, [step("chat"), command, gate, started("chat", 1, 1), child("sub", "chat", 1)]);
    all(&mut run, [write("chat", 1, Write::TurnStarted { turn: 1, at: 2 }), started("sub", 1, 2)]);
    for other in ["check", "gate"] {
        assert_eq!(run.accepts(&say(other)), Err(Refused::Unsupported));
    }
    assert_eq!((run.accepts(&say("chat")), run.accepts(&say("sub"))), (Ok(()), Ok(())));
    all(&mut run, [write("chat", 1, turn), ended("sub", 1, 3, Outcome::Done)]);
    assert_eq!(run.steps()[0].status(), Status::Ended(Outcome::Done));
    assert_eq!(run.accepts(&say("chat")), Ok(()), "una sesión en reposo sigue");
    assert_eq!(run.accepts(&say("sub")), Err(Refused::NotWorking), "un subagente acabado no");
}

#[test]
fn a_closed_run_without_steps_is_not_pending() {
    let mut run = workflow();
    assert_eq!(run.status(), Status::Pending);
    all(&mut run, [Report::Closed { at: 1 }]);
    assert_eq!(run.status(), Status::Ended(Outcome::Stopped));
}

#[test]
fn each_step_keeps_its_worktree_and_its_changes() {
    let mut run = workflow();
    let changes = |commit: &str, files| Changes {
        commit: commit.into(),
        diff: DiffStat { files, ..DiffStat::default() },
    };
    let steps = [("a", 1, "abc", 1), ("b", 2, "def", 2), ("c", 2, "fed", 3)];
    for (name, tree, commit, files) in steps {
        let step = StepInfo { worktree: Some(WorktreeId(tree)), ..info(name, StepKind::Agent) };
        let (of, changes) = (id(name), changes(commit, files));
        let changed = Report::Changes { step: of, attempt: 1, changes };
        all(&mut run, [Report::Step { step }, started(name, 1, 1), changed]);
        all(&mut run, [ended(name, 1, 2, Outcome::Done)]);
    }
    let run: Run = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
    for (name, tree, commit, files) in steps {
        let step = run.step(&id(name)).unwrap();
        assert_eq!(step.info.worktree, Some(WorktreeId(tree)));
        assert_eq!(step.current().unwrap().changes, Some(changes(commit, files)));
    }
}

#[test]
fn a_program_from_outside_cannot_touch_what_is_ours() {
    let session = RunId::Session(SessionId(1));
    for (id, program) in [(RunId::External(1), None), (session, Some("ci".to_owned()))] {
        assert_eq!(Run::new(id, program, "x".into(), ALL, 0), Err(Rejected::NotAllowed));
    }
    let mut run = external();
    all(&mut run, [step("a"), started("a", 1, 1)]);
    let engine = StepInfo { engine: Some(Engine::default()), ..info("b", StepKind::Agent) };
    let folder = StepInfo { worktree: Some(WorktreeId(1)), ..info("b", StepKind::Agent) };
    let files = vec![Attachment { name: "a".into(), path: "/etc/passwd".into(), bytes: 1 }];
    let add = |content| entry("a", 1, 0, "e0", Change::Add { content });
    let changes = Changes { commit: "abc".into(), diff: DiffStat::default() };
    let expired: Failure = Problem::SessionExpired { tool: Backend::Claude }.into();
    let finished = Write::Finished { at: 1, outcome: Outcome::Done, result: String::new() };
    for report in [
        Report::Step { step: engine },
        Report::Step { step: folder },
        add(Content::Person { text: "x".into(), files }),
        add(Content::Problem { failure: expired.clone() }),
        add(Content::Note { notice: Notice::Approved }),
        Report::Changes { step: id("a"), attempt: 1, changes },
        need("a", 1, "q", Ask::Approve { commit: Some("abc".into()) }),
        write("a", 1, finished),
        Report::Ended {
            step: id("a"),
            attempt: 1,
            at: 2,
            outcome: Outcome::Failed,
            error: Some(expired),
            result: String::new(),
        },
    ] {
        refuses(&mut run, report, Rejected::NotAllowed);
    }
    all(&mut run, [need("a", 1, "q", Ask::Approve { commit: None })]);
}

#[test]
fn everything_has_a_limit() {
    for bad in ["", "a b", "ñ", "a\n", &"a".repeat(121)] {
        assert_eq!(Id::try_from(bad), Err(Rejected::BadId), "{bad:?}");
        assert!(serde_json::from_value::<Id>(bad.into()).is_err());
    }
    let mut run = workflow();
    for title in [" ".into(), "a\nb".into(), "ñ".repeat(201)] {
        refuses(&mut run, Report::Title { title }, Rejected::BadText);
    }
    all(&mut run, [step("a"), started("a", 1, 1), says("a", 1, 0, "")]);
    let long = "x".repeat(MAX_ENTRY_BYTES + 1);
    let too_long = Rejected::TooLong { max: MAX_ENTRY_BYTES as u32 };
    refuses(&mut run, says("a", 1, 1, &long), too_long.clone());
    refuses(&mut run, more("a", 1, 0, 0, &long), too_long);
    for i in 0..MAX_NEEDS {
        all(&mut run, [need("a", 1, &format!("q{i}"), questions())]);
    }
    refuses(&mut run, need("a", 1, "q", questions()), Rejected::TooMany { max: MAX_NEEDS as u32 });
    let big = Ask::Questions { questions: vec!["x".repeat(MAX_TEXTS_BYTES)] };
    refuses(&mut run, need("a", 1, "q", big), Rejected::TooLong { max: MAX_TEXTS_BYTES as u32 });
    for i in 1..MAX_STEPS {
        all(&mut run, [step(&format!("s{i}"))]);
    }
    refuses(&mut run, step("z"), Rejected::TooMany { max: MAX_STEPS as u32 });
}

#[test]
fn a_long_conversation_keeps_the_end_and_fits_in_a_message() {
    let mut run = workflow();
    all(&mut run, [step("a"), started("a", 1, 1)]);
    let text = "\u{1}".repeat(60_000);
    for i in 0..40 {
        all(&mut run, [write("a", 1, Write::TurnStarted { turn: i + 1, at: 1 })]);
        all(&mut run, [says("a", 1, i.into(), &text)]);
        let (turn, outcome) = (i + 1, Outcome::Done);
        let end = Write::TurnEnded { turn, at: 2, outcome, cost_usd: None };
        all(&mut run, [write("a", 1, end)]);
    }
    let kept = transcript(&run, "a", 1);
    assert_eq!((kept.next(), kept.turns.back().unwrap().number), (40, 40));
    assert!(kept.first > 0 && kept.turns[0].first == kept.first);
    assert!(serde_json::to_string(kept).unwrap().len() < crate::protocol::MAX_LINE_BYTES);
    ignores(&mut run, says("a", 1, 0, &text));
    ignores(&mut run, more("a", 1, 0, 0, "x"));
}

#[test]
fn the_worst_outline_fits_in_a_message() {
    let long = |n: usize| format!("{n:\"<120}");
    let name = "🚀".repeat(MAX_NAME_CHARS);
    let mut run = workflow();
    for i in 0..MAX_STEPS {
        let id = id(&long(i));
        let kind = StepKind::Command;
        let step = StepInfo { id: id.clone(), name: name.clone(), ..info("a", kind) };
        all(&mut run, [Report::Step { step }]);
        for attempt in 1..=2 {
            all(&mut run, [started(id.as_str(), attempt, u64::MAX)]);
            let (step, model) = (id.clone(), Some(name.clone()));
            let progress = Report::Progress {
                step,
                attempt,
                model,
                tokens: Some(u64::MAX),
                cost_usd: Some(0.1),
                log_lines: Some(u64::MAX),
            };
            all(&mut run, [progress, ended(id.as_str(), attempt, 1, Outcome::Failed)]);
        }
    }
    for i in 1..MAX_STEPS {
        all(&mut run, [link(&long(i - 1), &long(i))]);
    }
    refuses(&mut run, queued(&long(0), 3), Rejected::TooMany { max: MAX_ATTEMPTS as u32 });
    let len = serde_json::to_string(&run).unwrap().len();
    assert!(len + 6 * MAX_TEXTS_BYTES < crate::protocol::MAX_LINE_BYTES, "{len}");
}

#[test]
fn the_outline_travels_without_its_conversations() {
    let mut run = workflow();
    all(&mut run, [step("a"), started("a", 1, 1), says("a", 1, 0, "secreto")]);
    let json = serde_json::to_string(&run).unwrap();
    assert!(!json.contains("secreto"));
    let mut back: Run = serde_json::from_str(&json).unwrap();
    for report in [says("a", 1, 1, "x"), ended("a", 1, 2, Outcome::Done), Report::Closed { at: 2 }]
    {
        refuses(&mut back, report, Rejected::NotLoaded);
    }
    let kept = serde_json::to_string(transcript(&run, "a", 1)).unwrap();
    back.load(&id("a"), 1, serde_json::from_str(&kept).unwrap()).unwrap();
    assert_eq!(back, run);
    all(&mut back, [says("a", 1, 1, "x")]);
    assert_eq!(back.unload(&id("a"), 1), Err(Rejected::StillOpen));
    all(&mut back, [ended("a", 1, 2, Outcome::Done)]);
    back.unload(&id("a"), 1).unwrap();
    all(&mut back, [started("a", 2, 3), Report::Closed { at: 4 }]);
}

#[test]
fn whoever_watches_a_step_only_needs_its_writes() {
    let (mut run, mut seen) = (workflow(), Transcript::default());
    for report in whole_life() {
        for written in run.apply(report).unwrap().writes {
            if (written.step.as_str(), written.attempt) == ("work", 1) {
                assert_eq!(seen.write(written.write), Ok(true));
            }
        }
    }
    assert_eq!(seen, *transcript(&run, "work", 1));
}

#[test]
fn reports_and_orders_survive_the_trip() {
    for report in whole_life() {
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), report);
    }
    let json = r#"{"type":"approve","step":"gate","need":"ok","commit":"abc"}"#;
    let order: Order = serde_json::from_str(json).unwrap();
    assert_eq!(serde_json::to_string(&order).unwrap(), json);
    let ids = [RunId::Session(SessionId(1)), RunId::Workflow(JobId(1)), RunId::External(1)];
    assert_eq!(ids.map(|id| id.to_string()), ["S-01", "J-01", "X-01"]);
}

#[test]
fn disordered_reports_never_break_a_run() {
    let mut reports = whole_life();
    reports.extend([
        child("work", "e1", 1),
        child("gate", "gate", 1),
        link("gate", "work"),
        queued("e1", 2),
        started("e1", 2, 0),
        started("work", u32::MAX, 0),
        says("work", 1, u64::MAX, "x"),
        more("work", 1, 1, 0, "x"),
        ended("spare", 0, 0, Outcome::Done),
        ended("work", 3, 0, Outcome::Skipped),
    ]);
    let mut seed = 7_u64;
    for _ in 0..200 {
        let mut run = workflow();
        for _ in 0..150 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
            let report = &reports[(seed >> 33) as usize % reports.len()];
            if matches!(report, Report::Closed { .. }) && seed >> 60 != 0 {
                continue;
            }
            let before = run.clone();
            let changed = run.apply(report.clone()).is_ok_and(|applied| applied.changed());
            assert_eq!(changed, run != before, "{report:?}");
            for step in run.steps() {
                let numbers: Vec<_> = step.attempts.iter().map(|a| a.number).collect();
                assert_eq!(numbers, (1..=numbers.len() as u32).collect::<Vec<_>>());
                let past = step.attempts.iter().rev().skip(1);
                assert!(past.into_iter().all(|a| a.ended.is_some()));
            }
        }
    }
}

#[test]
fn permission_needs_wait_without_failing_and_external_cannot_change_mode() {
    let mut run = workflow();
    assert_eq!(run.mode(), crate::PermissionMode::Sandbox);
    let ask = |own| Report::Mode { mode: crate::PermissionMode::Ask, own };
    assert!(run.apply(ask(false)).unwrap().outline);
    assert_eq!((run.mode(), run.own_mode()), (crate::PermissionMode::Ask, false));
    assert!(run.apply(ask(true)).unwrap().outline);
    assert!(run.own_mode());
    assert!(!run.apply(ask(true)).unwrap().outline);
    run.apply(step("work")).unwrap();
    run.apply(started("work", 1, 10)).unwrap();
    let need = Need {
        id: id("p1"),
        at: 11,
        ask: Ask::Permission { tool: "Bash".into(), detail: "ls".into(), allow_session: true },
        settled: false,
    };
    run.apply(Report::Need { step: id("work"), attempt: 1, need: need.clone() }).unwrap();
    assert_eq!(run.status(), Status::Waiting);
    let decide = Order::Decide {
        step: id("work"),
        need: id("p1"),
        decision: crate::PermissionDecision::AllowOnce,
    };
    assert_eq!(run.accepts(&decide), Ok(()));
    let approve = Order::Approve { step: id("work"), need: id("p1"), commit: None };
    assert_eq!(run.accepts(&approve), Err(Refused::NotWaiting));
    run.apply(Report::Settled { step: id("work"), attempt: 1, need: id("p1") }).unwrap();
    assert_eq!(run.status(), Status::Working);
    assert_eq!(run.accepts(&decide), Err(Refused::NotWaiting));

    let mut ext = external();
    assert_eq!(
        ext.apply(Report::Mode { mode: crate::PermissionMode::FullAccess, own: true }),
        Err(Rejected::NotAllowed)
    );
    ext.apply(step("work")).unwrap();
    ext.apply(started("work", 1, 10)).unwrap();
    assert_eq!(
        ext.apply(Report::Need { step: id("work"), attempt: 1, need }),
        Err(Rejected::NotAllowed)
    );
}
