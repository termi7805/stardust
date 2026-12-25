use super::*;
use crate::{ToolCall, ToolEnd, ToolKind};

fn starting(c: &mut Transcript, text: &str, at: u64) {
    put(c, c.starting(at));
    if !text.is_empty() {
        put(c, c.adding(Content::Person { text: text.into(), files: vec![] }));
    }
}

fn put(c: &mut Transcript, write: Write) {
    c.write(write).unwrap();
}

fn put_all(c: &mut Transcript, writes: Vec<Write>) {
    writes.into_iter().for_each(|write| put(c, write));
}

fn say(c: &mut Transcript, text: &str) {
    put_all(c, c.saying(text));
}

fn call(c: &mut Transcript, id: &str, kind: ToolKind, detail: &str) {
    let (tool, detail) = ("Bash".into(), detail.into());
    put(c, c.calling(id, ToolCall { kind, tool, detail, started_at: Some(3), ended: None }));
}

fn end(c: &mut Transcript, id: &str) {
    let id = id.try_into().unwrap();
    put(c, c.ending(&id, ToolEnd { at: Some(5), failed: false }).unwrap());
}

fn finish(c: &mut Transcript, cost_usd: Option<f64>, at: u64) {
    put(c, c.finishing(Outcome::Done, cost_usd, at).unwrap());
}

#[test]
fn text_continues_until_something_else_happens() {
    let mut c = Transcript::default();
    for text in ["\n\n", "\n\nho", "la"] {
        say(&mut c, text);
    }
    call(&mut c, "a", ToolKind::Run, "ls");
    say(&mut c, "\n\n");
    say(&mut c, "ya");
    call(&mut c, "b", ToolKind::Run, "ls");
    end(&mut c, "a");
    assert_eq!(c.ending(&"a".try_into().unwrap(), ToolEnd { at: None, failed: true }), None);
    let stopped = c.stopping(9);
    put_all(&mut c, stopped);
    let agent = |text: &str| Content::Agent { text: text.into() };
    assert_eq!((&c.entries[0].content, &c.entries[2].content), (&agent("hola"), &agent("ya")));
    let ended = |i: usize| match &c.entries[i].content {
        Content::Tool(call) => call.ended.unwrap(),
        _ => panic!(),
    };
    assert_eq!(ended(1), ToolEnd { at: Some(5), failed: false });
    assert_eq!(ended(3), ToolEnd { at: Some(9), failed: true });
}

#[test]
fn a_tool_keeps_its_name_unless_it_is_taken() {
    let mut c = Transcript::default();
    for id in ["item_1", "item_1", "4", "con espacio", ""] {
        call(&mut c, id, ToolKind::Run, "ls");
    }
    let ids: Vec<_> = c.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["item_1", "1", "2", "3", "4"]);
}

#[test]
fn only_the_subagents_at_work_in_this_turn_are_listed() {
    let mut c = Transcript::default();
    starting(&mut c, "uno", 0);
    call(&mut c, "viejo", ToolKind::Subagent, "mira viejo");
    finish(&mut c, None, 1);
    starting(&mut c, "dos", 2);
    call(&mut c, "a", ToolKind::Subagent, "mira a");
    call(&mut c, "b", ToolKind::Run, "ls");
    call(&mut c, "c", ToolKind::Subagent, "mira c");
    let listed = |c: &Transcript| c.subagents().map(|(_, s)| s.detail.clone()).collect::<Vec<_>>();
    assert_eq!(listed(&c), ["mira a", "mira c"]);
    end(&mut c, "a");
    assert_eq!(listed(&c), ["mira c"]);
    let stopped = c.stopping(9);
    put_all(&mut c, stopped);
    assert!(listed(&c).is_empty());
}

#[test]
fn turns_know_what_was_said_in_them_and_what_they_cost() {
    let mut c = Transcript::default();
    say(&mut c, "de antes");
    for (text, at) in [("uno", 10), ("dos", 20)] {
        starting(&mut c, text, at);
        say(&mut c, "vale");
        finish(&mut c, Some(0.5), at + 5);
    }
    assert_eq!(c.finishing(Outcome::Failed, Some(9.), 99), None);
    assert_eq!((c.entries_of(0), c.entries_of(1)), (1..3, 3..5));
    let ended = c.turn_ending_at(2).unwrap().ended.unwrap();
    assert_eq!((ended.at, ended.cost_usd), (15, Some(0.5)));
    assert!(c.turn_ending_at(1).is_none() && c.turn_ending_at(0).is_none());

    say(&mut c, &"ñ línea\n".repeat(200_000));
    assert_eq!((c.turns.len(), c.entries_of(0)), (1, 0..c.entries.len()));
}

#[test]
fn a_turn_nobody_wrote_starts_without_a_message() {
    let mut c = Transcript::default();
    assert!(!c.is_working());
    starting(&mut c, "", 1);
    say(&mut c, "hola");
    assert!(c.is_working() && c.entries.len() == 1);
    finish(&mut c, None, 2);
    assert!(!c.is_working());
    assert_eq!(c.turn_ending_at(0).unwrap().first, 0);
}

#[test]
fn a_reply_is_everything_the_agent_said_in_its_turn() {
    let mut c = Transcript::default();
    starting(&mut c, "uno", 0);
    say(&mut c, "**Miro**\n");
    call(&mut c, "a", ToolKind::Run, "ls");
    say(&mut c, "- hecho\n");
    call(&mut c, "b", ToolKind::Run, "ls");
    for text in ["Fin.\n", "Otro."] {
        let added = c.adding(Content::Agent { text: text.into() });
        put(&mut c, added);
    }
    finish(&mut c, None, 1);
    starting(&mut c, "dos", 0);
    call(&mut c, "c", ToolKind::Run, "ls");
    finish(&mut c, None, 1);
    starting(&mut c, "tres", 0);
    let long = "ñ línea\n".repeat(MAX_ENTRY_BYTES / 5);
    say(&mut c, &long);
    let reply = |turn: usize| c.reply(c.turns[turn].first);
    assert_eq!(reply(0).unwrap(), "**Miro**\n\n- hecho\n\nFin.\n\nOtro.");
    assert_eq!(reply(1), None);
    assert!(c.said_in(&c.turns[2]).count() > 1);
    assert_eq!(reply(2).unwrap(), long.trim_end());
    assert_eq!(c.reply(99), None);
    let whole = c.conversation().unwrap();
    assert!(whole.ends_with(&format!("tres\n\n{}", long.trim_end())));
    assert!(whole.contains("\n\nOtro.\n\ndos\n\ntres\n\n") && !whole.contains("ls"));
}

#[test]
fn a_huge_text_is_split_and_the_end_is_kept() {
    let huge = format!("{}fin", "ñ línea\n".repeat(200_000));
    let mut c = Transcript::default();
    call(&mut c, "a", ToolKind::Run, "ls");
    say(&mut c, &huge);
    let all = c.entries.iter().filter_map(|e| match &e.content {
        Content::Agent { text } if text.len() <= MAX_ENTRY_BYTES => Some(text.as_str()),
        _ => None,
    });
    let said = all.collect::<String>();
    assert!(c.first > 0 && said.len() > 300 * 1024 && huge.ends_with(&said));
}

#[test]
fn the_worst_transcript_fits_in_a_message() {
    let fits = |c: &Transcript| {
        c.first > 0 && serde_json::to_string(c).unwrap().len() < crate::protocol::MAX_LINE_BYTES
    };
    let mut c = Transcript::default();
    for _ in 0..200 {
        say(&mut c, &"\u{1}".repeat(10_000));
        call(&mut c, "x", ToolKind::Run, "ls");
    }
    assert!(fits(&c) && c.entries.len() > 10);
    let mut c = Transcript::default();
    for _ in 0..12_000 {
        call(&mut c, "1", ToolKind::Run, "");
    }
    assert!(fits(&c), "muchas entradas cortas también caben");
}

fn talk() -> Run {
    let id = RunId::Session(crate::SessionId(1));
    let can = Abilities { say: true, ..Abilities::default() };
    let mut run = Run::new(id, None, "Hola".into(), can, 0).unwrap();
    let tree = [
        ("chat", None, StepKind::Agent),
        ("a", Some("chat"), StepKind::Agent),
        ("b", Some("a"), StepKind::Agent),
        ("c", Some("chat"), StepKind::Command),
    ];
    for (id, above, kind) in tree {
        let id = Id::try_from(id).unwrap();
        let step = StepInfo {
            id: id.clone(),
            parent: above.map(|step| Parent { step: step.try_into().unwrap(), attempt: 1 }),
            name: id.to_string(),
            kind,
            engine: None,
            worktree: None,
        };
        run.apply(Report::Step { step }).unwrap();
        run.apply(Report::Started { step: id, attempt: 1, at: 1 }).unwrap();
    }
    run
}

#[test]
fn a_step_is_forgotten_with_everything_inside() {
    let mut run = talk();
    run.forget(&"a".try_into().unwrap());
    let left: Vec<_> = run.steps().iter().map(|s| s.info.id.as_str()).collect();
    assert_eq!(left, ["chat", "c"]);
}

#[test]
fn only_agents_that_can_still_answer_are_written_to() {
    let mut run = talk();
    let id = |id: &str| Id::try_from(id).unwrap();
    let say = |step: &str| Order::Say { step: id(step), text: "a".into(), files: vec![] };
    assert_eq!(run.accepts(&say("c")), Err(Refused::Unsupported), "un comando no escucha");
    assert_eq!(run.accepts(&say("a")), Ok(()), "un subagente en marcha");
    let ended = Report::Ended {
        step: id("a"),
        attempt: 1,
        at: 2,
        outcome: Outcome::Done,
        error: None,
        result: String::new(),
    };
    run.apply(ended).unwrap();
    assert_eq!(run.accepts(&say("a")), Err(Refused::NotWorking), "ya se fue");
    for write in [
        Write::TurnStarted { turn: 1, at: 1 },
        Write::TurnEnded { turn: 1, at: 2, outcome: Outcome::Done, cost_usd: None },
    ] {
        run.apply(Report::Write { step: id("chat"), attempt: 1, write }).unwrap();
    }
    assert_eq!(run.accepts(&say("chat")), Ok(()), "la sesión está en reposo");
}

#[test]
fn a_run_closed_before_its_first_step_is_over() {
    let id = RunId::External(1);
    let mut run = Run::new(id, Some("x".into()), "Hola".into(), Abilities::default(), 0).unwrap();
    assert_eq!(run.status(), Status::Pending);
    run.apply(Report::Closed { at: 1 }).unwrap();
    assert_eq!(run.status(), Status::Ended(Outcome::Stopped));
}
