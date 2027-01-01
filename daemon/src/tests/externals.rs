use stardust_core::{
    external::{self, Denied, Entrance, Known, MAX_LINE_BYTES, Told, VERSION},
    run::{Abilities, Ask, Rejected},
};

use super::*;

const ALL: &str =
    r#"{"say":true,"interrupt":true,"answer":true,"approve":true,"retry":true,"cancel":true}"#;

struct Connector {
    reader: BufReader<ReadHalf>,
    writer: WriteHalf,
}

impl Connector {
    async fn new(d: &Daemon) -> Self {
        let path = external::socket_path(&d.dir.path().join("run"));
        for _ in 0..200 {
            if let Ok(stream) = link::connect(&path) {
                let (read, writer) = stream.into_split();
                let mut new = Self { reader: BufReader::new(read), writer };
                assert_eq!(new.hear().await, Some(Told::Hello { version: VERSION }));
                return new;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se abre la entrada");
    }

    async fn open(d: &Daemon, program: &str, can: &str) -> (Self, u32, String) {
        let mut new = Self::new(d).await;
        match new.enter(program, can).await {
            Told::Opened { run, key } => (new, run, key),
            other => panic!("{other:?}"),
        }
    }

    async fn enter(&mut self, program: &str, can: &str) -> Told {
        self.say(&format!(
            r#"{{"type":"open","version":1,"program":"{program}","title":"Trabajo","can":{can}}}"#
        ))
        .await;
        self.hear().await.unwrap()
    }

    async fn resume(d: &Daemon, run: u32, key: &str) -> (Self, Told) {
        let mut new = Self::new(d).await;
        let resume = Entrance::Resume { version: VERSION, run, key: key.into(), can: None };
        new.say(&serde_json::to_string(&resume).unwrap()).await;
        let told = new.hear().await.unwrap();
        (new, told)
    }

    async fn say(&mut self, line: &str) {
        let _ = self.writer.write_all(format!("{line}\n").as_bytes()).await;
    }

    async fn hear(&mut self) -> Option<Told> {
        let (asked, limit) = (std::time::Instant::now(), Duration::from_secs(20));
        let mut line = std::pin::pin!(read_line(&mut self.reader));
        let line = loop {
            match timeout(limit, &mut line).await {
                Ok(line) => break line.ok()??,
                Err(_) => assert!(asked.elapsed() < limit, "no contesta"),
            }
        };
        Some(serde_json::from_slice(&line).unwrap())
    }

    async fn saved(&mut self) -> Vec<(u64, Rejected)> {
        let mut rejected = vec![];
        loop {
            match self.hear().await.expect("se ha cerrado") {
                Told::Rejected { line, reason } => rejected.push((line, reason)),
                Told::Saved { .. } => return rejected,
                other => panic!("{other:?}"),
            }
        }
    }

    async fn order(&mut self) -> Order {
        loop {
            match self.hear().await.expect("se ha cerrado") {
                Told::Order { order } => return order,
                Told::Saved { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    async fn refused(&mut self) -> Denied {
        loop {
            match self.hear().await.expect("se ha cerrado sin decir por qué") {
                Told::Refused { reason } => return reason,
                Told::Saved { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    async fn work(&mut self) {
        for line in [
            r#"{"type":"step","step":{"id":"a","name":"Paso","kind":"agent"}}"#,
            r#"{"type":"started","step":"a","attempt":1}"#,
        ] {
            self.say(line).await;
        }
    }

    async fn write(&mut self, position: usize, text: &str) {
        self.say(&added(position, text)).await;
    }
}

fn added(position: usize, text: &str) -> String {
    let text = serde_json::to_string(text).unwrap();
    format!(
        r#"{{"type":"write","step":"a","attempt":1,"write":{{"type":"entry","position":{position},"id":"m{position}","change":{{"type":"add","content":{{"type":"agent","text":{text}}}}}}}}}"#
    )
}

fn asks(id: &str, ask: &str) -> String {
    format!(
        r#"{{"type":"need","step":"a","attempt":1,"need":{{"id":"{id}","ask":{{"type":{ask}}}}}}}"#
    )
}

impl Client {
    async fn externals(&mut self) -> Vec<Run> {
        let Ok(Reply::State { runs, .. }) = self.call(Command::Subscribe).await else { panic!() };
        let runs = runs.into_iter().map(|outline| outline.run);
        runs.filter(|run| matches!(run.id(), RunId::External(_))).collect()
    }

    async fn external(&mut self, id: u32, done: impl Fn(&Run) -> bool) -> Run {
        for _ in 0..500 {
            let all = self.externals().await;
            if let Some(run) =
                all.into_iter().find(|run| run.id() == RunId::External(id) && done(run))
            {
                return run;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no se alcanza: {:#?}", self.externals().await);
    }

    async fn ask(&mut self, id: u32, order: Order) -> Result<Reply, String> {
        self.call(Command::Order { run: RunId::External(id), order }).await
    }

    async fn told(&mut self, id: u32) -> Vec<String> {
        let command = Command::Follow { run: RunId::External(id), step: step("a") };
        let Ok(Reply::Transcript { transcript, .. }) = self.call(command).await else { panic!() };
        let text = |content| if let Content::Agent { text } = content { text } else { panic!() };
        transcript.entries.into_iter().map(|entry| text(entry.content)).collect()
    }
}

fn waiting(run: &Run) -> bool {
    run.status() == Status::Waiting
}

#[test]
fn a_program_shows_its_work_and_hears_the_person() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut ci, id, _) = Connector::open(&d, "ci", ALL).await;
        ci.work().await;
        ci.write(0, "Voy").await;
        ci.say(&asks("rama", r#""questions","questions":["¿Cuál?"]"#)).await;
        ci.say(&asks("publicar", r#""approve""#)).await;
        let run = c.external(id, |run| run.needs().count() == 2).await;
        assert_eq!((run.program(), run.title()), (Some("ci"), "Trabajo"));
        assert!(run.connected());
        assert_eq!(c.told(id).await, ["Voy"]);

        let (a, need) = (step("a"), step("publicar"));
        for order in [
            Order::Say { step: a.clone(), text: "hola".into(), files: vec![] },
            Order::Interrupt { step: a.clone() },
            Order::Answer { step: a.clone(), need: step("rama"), text: "main".into() },
            Order::Approve { step: a.clone(), need: need.clone(), commit: None },
            Order::Cancel,
        ] {
            c.ask(id, order.clone()).await.unwrap();
            assert_eq!(ci.order().await, order);
        }
        let again = Order::Reject { step: a.clone(), need, reason: String::new() };
        assert!(c.ask(id, again).await.unwrap_err().contains("ya no espera"));
        let run = c.external(id, waiting).await;
        assert_eq!(run.needs().count(), 2, "solo el programa cuenta lo que ha pasado");

        ci.say(r#"{"type":"ended","step":"a","attempt":1,"outcome":"done"}"#).await;
        c.external(id, |run| run.status() == Status::Ended(How::Done)).await;
        c.ask(id, Order::Retry { step: a.clone() }).await.unwrap();
        assert_eq!(ci.order().await, Order::Retry { step: a });
        ci.say(r#"{"type":"closed"}"#).await;
        c.external(id, |run| run.closed_at().is_some()).await;
        assert!(c.ask(id, Order::Cancel).await.unwrap_err().contains("ya está cerrada"));
    });
}

#[test]
fn only_what_it_declares_is_sent() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut quiet, id, _) = Connector::open(&d, "ci", "{}").await;
        quiet.work().await;
        quiet.say(&asks("q", r#""questions","questions":["¿?"]"#)).await;
        quiet.say(&asks("p", r#""approve""#)).await;
        let run = c.external(id, waiting).await;
        assert_eq!(run.can(), Abilities::default());
        let a = || step("a");
        for order in [
            Order::Say { step: a(), text: "x".into(), files: vec![] },
            Order::Interrupt { step: a() },
            Order::Answer { step: a(), need: step("q"), text: "x".into() },
            Order::Approve { step: a(), need: step("p"), commit: None },
            Order::Reject { step: a(), need: step("p"), reason: "x".into() },
            Order::Retry { step: a() },
            Order::Cancel,
        ] {
            assert!(c.ask(id, order).await.unwrap_err().contains("no admite esa orden"));
        }
        quiet.saved().await;

        let (mut able, id, _) = Connector::open(&d, "ci", ALL).await;
        able.work().await;
        c.external(id, |run| run.status() == Status::Working).await;
        let files = vec![PathBuf::from("/etc/passwd")];
        let file = Order::Say { step: a(), text: "mira".into(), files };
        assert!(c.ask(id, file).await.unwrap_err().contains("no admite esa orden"));
        let long = "x".repeat(1 << 20);
        for text in ["  ", &long] {
            let say = Order::Say { step: a(), text: text.into(), files: vec![] };
            assert!(c.ask(id, say).await.is_err());
        }
        assert_eq!(able.saved().await, []);
    });
}

#[test]
fn only_its_key_returns_to_a_run() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (one, first, key) = Connector::open(&d, "ci", ALL).await;
        let (two, second, other) = Connector::open(&d, "ci", ALL).await;
        assert!(key.len() == 64 && key != other && first != second);
        let refused = |reason| Told::Refused { reason };
        assert_eq!(Connector::resume(&d, first, &key).await.1, refused(Denied::Busy));
        let mut almost = key.clone();
        let last = if almost.pop() == Some('0') { '1' } else { '0' };
        almost.push(last);
        for (run, wrong) in [
            (first, other.clone()),
            (second, key.clone()),
            (first, almost),
            (first, String::new()),
            (first, key.to_uppercase()),
            (99, key.clone()),
            (0, "0".repeat(64)),
        ] {
            let told = Connector::resume(&d, run, &wrong).await.1;
            assert_eq!(told, refused(Denied::BadKey), "{run}");
        }
        drop((one, two));
        c.external(first, |run| !run.connected()).await;
        let told = Connector::resume(&d, first, &other).await.1;
        assert_eq!(told, refused(Denied::BadKey));

        let shown = serde_json::to_string(&c.externals().await).unwrap();
        assert!(!shown.contains(&key));
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        for file in fs::read_dir(d.dir.path().join("data")).unwrap() {
            let file = file.unwrap().path();
            let Ok(kept) = fs::read(&file) else { continue };
            let found = kept.windows(key.len()).any(|part| part == key.as_bytes());
            assert!(!found, "{}", file.display());
        }
    });
}

#[test]
fn two_programs_never_step_on_each_other() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut one, first, _) = Connector::open(&d, "ci", ALL).await;
        let (mut two, second, _) = Connector::open(&d, "ci", "{}").await;
        one.work().await;
        one.write(0, "uno").await;
        c.external(first, |run| run.status() == Status::Working).await;
        two.say(&added(0, "dos")).await;
        assert_eq!(two.saved().await, [(2, Rejected::UnknownStep(step("a")))]);
        two.say(&format!(r#"{{"type":"title","title":"mío","run":{first}}}"#)).await;
        two.say(r#"{"type":"closed"}"#).await;
        let second = c.external(second, |run| run.closed_at().is_some()).await;
        assert_eq!((second.title(), second.steps().len()), ("mío", 0));
        let first = c.external(first, |run| run.connected()).await;
        assert_eq!((first.title(), first.status()), ("Trabajo", Status::Working));
        c.ask(1, Order::Cancel).await.unwrap();
        assert_eq!(one.order().await, Order::Cancel);
    });
}

#[test]
fn a_hostile_program_reaches_nothing_of_ours() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let commit = c.at_gate(&d).await;
        let session = c.open(&d, "hola").await;
        c.turn(session).await;
        let (mut bad, id, _) = Connector::open(&d, "malo", ALL).await;
        bad.work().await;
        let content = |content: &str| {
            format!(
                r#"{{"type":"write","step":"a","attempt":1,"write":{{"type":"entry","position":0,"id":"m","change":{{"type":"add","content":{content}}}}}}}"#
            )
        };
        let forbidden = [
            r#"{"type":"project","project":1}"#.to_owned(),
            r#"{"type":"archived","archived":true}"#.into(),
            r#"{"type":"connected","can":{}}"#.into(),
            r#"{"type":"disconnected"}"#.into(),
            r#"{"type":"step","step":{"id":"b","name":"b","kind":"agent","worktree":1}}"#.into(),
            format!(
                r#"{{"type":"changes","step":"a","attempt":1,"changes":{{"commit":"{commit}","diff":{{"files":1,"added":1,"removed":0}}}}}}"#
            ),
            asks("p", &format!(r#""approve","commit":"{commit}""#)),
            content(
                r#"{"type":"person","text":"x","files":[{"name":"a","path":"/etc/passwd","bytes":1}]}"#,
            ),
            content(r#"{"type":"note","notice":"approved"}"#),
        ];
        let count = forbidden.len() as u64;
        for line in &forbidden {
            bad.say(line).await;
        }
        let approve = serde_json::to_string(&Request { id: 1, command: approve(&commit) }).unwrap();
        let delete = serde_json::to_string(&Request { id: 2, command: delete(session) }).unwrap();
        let garbage = [
            approve.as_str(),
            &delete,
            "",
            "null",
            "[]",
            "{",
            r#"{"type":"subscribe"}"#,
            r#"{"type":"title"}"#,
        ];
        for line in garbage {
            bad.say(line).await;
        }
        bad.writer.write_all(b"\"\xff\xfe\"\n").await.unwrap();
        let rejected = bad.saved().await;
        assert_eq!(rejected.len(), forbidden.len() + garbage.len() + 1, "{rejected:?}");
        for (line, reason) in rejected {
            let last = 3 + count;
            let expected = if line <= last { Rejected::NotAllowed } else { Rejected::BadMessage };
            assert_eq!(reason, expected, "línea {line}");
        }
        let run = c.external(id, |run| run.status() == Status::Working).await;
        assert!(run.project().is_none() && run.connected() && run.steps().len() == 1);
        assert_eq!(c.job().await.status(), JobStatus::Checkpoint);
        assert!(d.fake.merges.borrow().is_empty());
        assert_eq!(c.sessions().await.len(), 1);
    });
}

#[test]
fn what_it_writes_is_cleaned() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut bad, id, _) = Connector::open(&d, "c\u{202e}i", ALL).await;
        bad.say(r#"{"type":"title","title":"\u001b[31mroja\u001b[0m \u202etxt"}"#).await;
        bad.work().await;
        bad.write(0, "\x1b]0;x\x07hola\u{200b}\x1b[2J").await;
        let run = c.external(id, |run| run.status() == Status::Working).await;
        assert_eq!((run.program(), run.title()), (Some("c‹U+202E›i"), "roja ‹U+202E›txt"));
        assert_eq!(bad.saved().await, []);
        assert_eq!(c.told(id).await, ["hola‹U+200B›"]);

        for (program, title) in [("", "x"), ("  ", "x"), ("x", ""), (&*"x".repeat(201), "x")] {
            let mut new = Connector::new(&d).await;
            new.say(&format!(
                r#"{{"type":"open","version":1,"program":"{program}","title":"{title}"}}"#
            ))
            .await;
            assert_eq!(new.refused().await, Denied::BadText);
            assert_eq!(new.hear().await, None);
        }
    });
}

#[test]
fn the_entrance_does_not_wait_forever() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut lost = Connector::new(&d).await;
        let mut other = Connector::new(&d).await;
        other.say(r#"{"type":"open","version":2,"program":"x","title":"x"}"#).await;
        assert_eq!(other.refused().await, Denied::Version { expected: VERSION });
        tokio::time::pause();
        assert_eq!(lost.refused().await, Denied::TooLate);
        assert_eq!(lost.hear().await, None);
    });
}

#[test]
fn a_message_has_a_limit() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let long = "x".repeat(MAX_LINE_BYTES + 1);
        let too_long = Denied::TooLong { max: MAX_LINE_BYTES as u32 };
        let mut new = Connector::new(&d).await;
        new.say(&long).await;
        assert_eq!(new.refused().await, too_long);
        let (mut open, id, _) = Connector::open(&d, "ci", ALL).await;
        open.work().await;
        open.say(&long).await;
        assert_eq!(open.refused().await, too_long);
        let run = d.client().await.external(id, |run| !run.connected()).await;
        assert_eq!(run.steps().len(), 1);
    });
}

#[test]
fn a_run_has_a_limit() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut wide, _, _) = Connector::open(&d, "ancho", ALL).await;
        tokio::time::pause();
        let name = "n".repeat(190);
        for i in 0..450 {
            let id = format!("{i}-{}", "i".repeat(100));
            wide.say(&format!(
                r#"{{"type":"step","step":{{"id":"{id}","name":"{name}","kind":"agent"}}}}"#
            ))
            .await;
        }
        let mut rejected = vec![];
        while !matches!(rejected.last(), Some((451, _))) {
            rejected.extend(wide.saved().await);
        }
        assert_eq!(rejected[0].1, Rejected::TooLong { max: 128 * 1024 });

        let (mut long, id, _) = Connector::open(&d, "largo", ALL).await;
        long.work().await;
        let text = "x".repeat(60_000);
        for i in 0..75 {
            long.write(i, &text).await;
        }
        let mut rejected = vec![];
        while !matches!(rejected.last(), Some((78, _))) {
            rejected.extend(long.saved().await);
        }
        assert_eq!(rejected[0].1, Rejected::TooLong { max: 4 * 1024 * 1024 });
        assert!(c.told(id).await.len() < 10);
        long.say(r#"{"type":"ended","step":"a","attempt":1,"outcome":"done"}"#).await;
        long.say(r#"{"type":"closed"}"#).await;
        let run = c.external(id, |run| run.closed_at().is_some()).await;
        assert_eq!(run.status(), Status::Ended(How::Done), "siempre puede terminar");
    });
}

#[test]
fn a_program_cannot_fill_the_list() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let mut open = vec![];
        for _ in 0..8 {
            open.push(Connector::open(&d, "ci", ALL).await.0);
        }
        let mut more = Connector::new(&d).await;
        let told = more.enter("ci", ALL).await;
        assert_eq!(told, Told::Refused { reason: Denied::TooMany { max: 8 } });
        let (mut other, ..) = Connector::open(&d, "otro", ALL).await;
        other.work().await;
        drop(open);
        c.external(8, |run| !run.connected()).await;
        for _ in 0..2 {
            Connector::open(&d, "ci", ALL).await;
        }
        let mut more = Connector::new(&d).await;
        assert_eq!(more.enter("ci", ALL).await, Told::Refused { reason: Denied::TooFast });
        assert_eq!(c.externals().await.len(), 11);
    });
}

#[test]
fn the_work_of_others_never_hides_ours() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        c.at_gate(&d).await;
        let session = c.open(&d, "hola").await;
        c.turn(session).await;
        let question = "¿".repeat(40_000);
        for i in 0..40 {
            let (mut loud, ..) = Connector::open(&d, &format!("p{i}"), ALL).await;
            loud.work().await;
            loud.say(&asks("q", &format!(r#""questions","questions":["{question}"]"#))).await;
        }
        sleep(Duration::from_millis(200)).await;
        let shown = c.externals().await.len();
        assert!((20..40).contains(&shown), "{shown}");
        assert_eq!(c.sessions().await.len(), 1);
        assert_eq!(c.job().await.status(), JobStatus::Checkpoint);
    });
}

#[test]
fn a_lost_program_returns_where_it_was() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let (mut ci, id, key) = Connector::open(&d, "ci", ALL).await;
        ci.work().await;
        ci.write(0, "uno").await;
        ci.write(1, "dos").await;
        ci.say(&asks("p", r#""approve""#)).await;
        ci.saved().await;
        drop(ci);
        let mut c = d.client().await;
        let run = c.external(id, |run| !run.connected()).await;
        assert_eq!(run.status(), Status::Waiting, "sin conexión no es un fallo");
        let approve = || Order::Approve { step: step("a"), need: step("p"), commit: None };
        assert!(c.ask(id, approve()).await.unwrap_err().contains("no está conectado"));
        d.restart().await;
        let mut c = d.client().await;
        let run = c.external(id, |run| !run.connected()).await;
        assert_eq!((run.status(), run.program()), (Status::Waiting, Some("ci")));
        assert_eq!(c.told(id).await, ["uno", "dos"]);

        let (mut ci, told) = Connector::resume(&d, id, &key).await;
        let known = Known { step: step("a"), attempt: 1, next: 2, started: true, ended: false };
        assert_eq!(told, Told::Resumed { run: id, steps: vec![known] });
        ci.work().await;
        for (i, text) in ["uno", "dos", "tres"].into_iter().enumerate() {
            ci.write(i, text).await;
        }
        ci.say(&asks("p", r#""approve""#)).await;
        assert_eq!(ci.saved().await, []);
        assert_eq!(c.told(id).await, ["uno", "dos", "tres"]);
        let run = c.external(id, |run| run.connected()).await;
        assert_eq!((run.steps().len(), run.needs().count()), (1, 1));
        let need = run.needs().next().unwrap().1;
        assert_eq!(need.ask, Ask::Approve { commit: None });
        c.ask(id, approve()).await.unwrap();
        assert_eq!(ci.order().await, approve());

        d.restart().await;
        let mut c = d.client().await;
        c.external(id, |run| !run.connected()).await;
        assert_eq!(c.told(id).await, ["uno", "dos", "tres"]);
        assert_ne!(Connector::open(&d, "ci", ALL).await.1, id);
    });
}

#[test]
fn a_closed_run_cannot_be_opened_again() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut ci, id, key) = Connector::open(&d, "ci", ALL).await;
        ci.work().await;
        ci.say(r#"{"type":"closed"}"#).await;
        ci.write(0, "tarde").await;
        assert_eq!(ci.saved().await, [(5, Rejected::Closed)]);
        drop(ci);
        c.external(id, |run| !run.connected()).await;
        let told = Connector::resume(&d, id, &key).await.1;
        assert_eq!(told, Told::Refused { reason: Denied::Closed });
    });
}

#[test]
fn the_person_removes_the_work_of_a_program() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let (mut ci, id, key) = Connector::open(&d, "ci", ALL).await;
        ci.work().await;
        ci.write(0, "hola").await;
        ci.saved().await;
        let delete = || Command::Delete { run: RunId::External(id) };
        c.call(delete()).await.unwrap();
        assert_eq!(ci.hear().await, Some(Told::Deleted));
        assert_eq!(ci.hear().await, None);
        assert_eq!(c.externals().await, []);
        assert!(c.call(delete()).await.unwrap_err().contains("no existe X-01"));
        d.restart().await;
        assert_eq!(d.client().await.externals().await, []);
        let told = Connector::resume(&d, id, &key).await.1;
        assert_eq!(told, Told::Refused { reason: Denied::BadKey });
        assert_eq!(Connector::open(&d, "ci", ALL).await.1, id + 1, "un número no se repite");
    });
}

#[test]
fn old_and_unreadable_work_of_others_does_not_stay() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        for _ in 0..3 {
            Connector::open(&d, "ci", ALL).await;
        }
        d.stop.cancel();
        (&mut d.task).await.unwrap().unwrap();
        let db = rusqlite::Connection::open(d.dir.path().join("data/stardust.db")).unwrap();
        db.execute_batch(
            "UPDATE runs SET data = json_set(data, '$.touched_at', 1)
                 WHERE origin = 'external' AND number = 1;
             UPDATE runs SET data = '{' WHERE origin = 'external' AND number = 2;",
        )
        .unwrap();
        drop(db);
        (d.stop, d.task) = start(d.dir.path(), &d.fake);
        let left = d.client().await.externals().await;
        assert_eq!(left.iter().map(Run::id).collect::<Vec<_>>(), [RunId::External(3)]);
    });
}
