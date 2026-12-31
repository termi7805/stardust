#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use stardust_core::{
    external::{self, Entrance, Told, admitted},
    protocol::{self, Reply, Request, ServerMessage},
    run::{Id, Order, Outcome, Report, Run, RunId, Status},
};
use stardust_runtime::{
    Tools,
    git::Repo,
    run::{Job, Limits, Outcome as End, RunRequest, run_with},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const DOCS: &str = include_str!("../../docs/external.md");
const OPEN: &str =
    r#"{"type":"open","version":1,"program":"ci","title":"Pruebas","can":{"cancel":true}}"#;

struct Service {
    dir: tempfile::TempDir,
    daemon: Child,
}

impl Service {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        for name in ["run", "home"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        fs::set_permissions(dir.path().join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = Self::start(dir.path());
        Self { dir, daemon }
    }

    fn start(dir: &Path) -> Child {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stardustd"));
        let daemon = environment(&mut command, dir).stdin(Stdio::null()).spawn().unwrap();
        until("arranca", || UnixStream::connect(external::socket_path(&dir.join("run"))).is_ok());
        daemon
    }

    fn stop(&mut self) {
        self.daemon.kill().unwrap();
        self.daemon.wait().unwrap();
    }

    fn report(&self) -> Reporter {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stardust"));
        environment(&mut command, self.dir.path()).arg("report");
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        Reporter { child, input, output }
    }

    fn runs(&self) -> Vec<Run> {
        let runs = match self.ask(protocol::Command::Subscribe) {
            Reply::State { runs, .. } => runs,
            other => panic!("{other:?}"),
        };
        runs.into_iter().map(|outline| outline.run).collect()
    }

    fn ask(&self, command: protocol::Command) -> Reply {
        let path = protocol::socket_path(&self.dir.path().join("run"));
        let mut stream = UnixStream::connect(path).unwrap();
        writeln!(stream, "{}", serde_json::to_string(&Request { id: 1, command }).unwrap())
            .unwrap();
        for line in BufReader::new(stream).lines() {
            let message = serde_json::from_str(&line.unwrap()).unwrap();
            if let ServerMessage::Reply { result, .. } = message {
                return result.unwrap();
            }
        }
        panic!("sin respuesta");
    }

    fn until(&self, what: &str, done: impl Fn(&Run) -> bool) -> Run {
        let mut found = None;
        until(what, || {
            found = self.runs().into_iter().next().filter(&done);
            found.is_some()
        });
        found.unwrap()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

struct Reporter {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Reporter {
    fn say(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    fn hear(&mut self) -> Told {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn end(mut self) -> Output {
        drop(self.input.take());
        self.child.wait_with_output().unwrap()
    }
}

fn environment<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
    let bin = Path::new(env!("CARGO_BIN_EXE_stardust")).parent().unwrap().display();
    command
        .env("HOME", dir.join("home"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("TMPDIR", dir)
        .env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()))
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "no llegó: {what}");
        sleep(Duration::from_millis(20));
    }
}

fn blocks(kind: &str) -> Vec<&'static str> {
    let start = format!("```{kind}\n");
    DOCS.split(&*start).skip(1).map(|rest| rest.split("```").next().unwrap()).collect()
}

fn step(id: &str) -> Id {
    id.try_into().unwrap()
}

#[test]
fn the_documented_example_works() {
    let script = blocks("sh")[0];
    let (web, need) = (step("web"), step("publish"));
    for (order, outcome, said) in [
        (
            Order::Approve { step: web.clone(), need: need.clone(), commit: None },
            Outcome::Done,
            "done\n",
        ),
        (
            Order::Reject { step: web.clone(), need, reason: "no".into() },
            Outcome::Stopped,
            "stopped\n",
        ),
        (Order::Cancel, Outcome::Stopped, "stopped\n"),
    ] {
        let service = Service::new();
        let path = service.dir.path().join("example.sh");
        fs::write(&path, script).unwrap();
        let mut command = Command::new("/bin/sh");
        environment(&mut command, service.dir.path()).arg(&path);
        let example = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let example = example.spawn().unwrap();
        let run = service.until("pide permiso", |run| run.status() == Status::Waiting);
        assert_eq!((run.program(), run.title()), (Some("deploy"), "Publish the website"));
        service.ask(protocol::Command::Order { run: run.id(), order });
        let output = example.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), said, "{output:?}");
        assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
        let run = service.until("se cierra", |run| run.closed_at().is_some());
        assert_eq!(run.status(), Status::Ended(outcome));
    }
}

#[test]
fn the_documented_messages_are_real() {
    let [entrances, told, reports] = blocks("json")[..] else { panic!("faltan ejemplos") };
    for line in entrances.lines() {
        serde_json::from_str::<Entrance>(line).unwrap_or_else(|e| panic!("{line}: {e}"));
    }
    for line in told.lines() {
        serde_json::from_str::<Told>(line).unwrap_or_else(|e| panic!("{line}: {e}"));
    }
    let can = Default::default();
    let mut run = Run::new(RunId::External(1), Some("ci".into()), "x".into(), can, 0).unwrap();
    let build = r#"{"type":"step","step":{"id":"build","name":"x","kind":"gate"}}"#;
    run.apply(serde_json::from_str(build).unwrap()).unwrap();
    for line in reports.lines() {
        let report: Report = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        let applied = run.apply(admitted(report, u64::MAX).unwrap());
        if let Err(e) = applied {
            assert!(line.contains(r#""step":{"id":"lint""#), "{line}: {e}");
        }
    }
    assert_eq!(run.step(&step("tests")).unwrap().status(), Status::Ended(Outcome::Failed));
}

#[test]
fn a_script_survives_a_restart_of_the_service() {
    let mut service = Service::new();
    let mut ci = service.report();
    ci.say(OPEN);
    let Told::Opened { run, .. } = ci.hear() else { panic!() };
    ci.say(r#"{"type":"step","step":{"id":"a","name":"a","kind":"agent"}}"#);
    ci.say(r#"{"type":"started","step":"a","attempt":1}"#);
    let entry = |i: u32| {
        format!(
            r#"{{"type":"write","step":"a","attempt":1,"write":{{"type":"entry","position":{i},"id":"m{i}","change":{{"type":"add","content":{{"type":"agent","text":"{i}"}}}}}}}}"#
        )
    };
    (0..5).for_each(|i| ci.say(&entry(i)));
    service.until("empieza", |run| run.status() == Status::Working);
    service.stop();
    (5..10).for_each(|i| ci.say(&entry(i)));
    ci.say("esto no vale");
    service.daemon = Service::start(service.dir.path());
    let Told::Rejected { line: 14, .. } = ci.hear() else { panic!("la línea es la del script") };
    ci.say(r#"{"type":"ended","step":"a","attempt":1,"outcome":"done"}"#);
    ci.say(r#"{"type":"closed"}"#);
    let output = ci.end();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "", "la vuelta no se nota");
    let runs = service.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (runs[0].id(), runs[0].status()),
        (RunId::External(run), Status::Ended(Outcome::Done))
    );
    let follow = protocol::Command::Follow { run: runs[0].id(), step: step("a") };
    let Reply::Transcript { transcript, .. } = service.ask(follow) else { panic!() };
    let ids: Vec<_> = transcript.entries.iter().map(|entry| entry.id.to_string()).collect();
    assert_eq!(ids, (0..10).map(|i| format!("m{i}")).collect::<Vec<_>>());
}

#[test]
fn a_script_learns_that_it_was_not_admitted() {
    let service = Service::new();
    for first in ["hola", r#"{"type":"resume","version":1,"run":1,"key":"x"}"#] {
        let mut bad = service.report();
        bad.say(first);
        assert!(matches!(bad.hear(), Told::Refused { .. }));
        let output = bad.end();
        assert!(!output.status.success() && !output.stderr.is_empty(), "{output:?}");
    }
    assert!(!service.report().end().status.success());
    let mut gone = service.report();
    gone.say(OPEN);
    let Told::Opened { run, .. } = gone.hear() else { panic!() };
    service.ask(protocol::Command::Delete { run: RunId::External(run) });
    assert_eq!(gone.hear(), Told::Deleted);
    assert!(!gone.end().status.success());
}

#[tokio::test]
async fn an_agent_cannot_use_this_entrance() {
    let service = Service::new();
    let base = service.dir.path().canonicalize().unwrap();
    let repo = base.join("repo");
    fs::create_dir(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "x"],
        &["config", "user.email", "x"],
        &["-c", "commit.gpgSign=false", "commit", "-q", "--allow-empty", "-m", "x"],
    ] {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    }
    let git = Repo::open(&repo, "main").await.unwrap();
    let head = git.head_of("main").await.unwrap();
    let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
    fs::copy(env!("CARGO_BIN_EXE_stardust"), worktree.join("stardust")).unwrap();
    fs::write(worktree.join("abre"), format!("{OPEN}\n")).unwrap();
    let runtime = base.join("run");
    let (runtime, socket) = (runtime.display(), external::socket_path(&runtime));
    let enter = format!("XDG_RUNTIME_DIR='{runtime}' ./stardust report <abre");

    let outside = Command::new("/bin/sh").args(["-c", &enter]).current_dir(&worktree).output();
    let outside = outside.unwrap();
    assert!(outside.status.success(), "{outside:?}");
    assert!(String::from_utf8_lossy(&outside.stdout).contains(r#""type":"opened""#));
    assert_eq!(service.runs().len(), 1);

    let socket = socket.display();
    let inside = format!(
        "./stardust 2>&1 | grep -q report && echo funciona
if {enter} >salida 2>&1; then echo entra; fi
if ./stardust report <abre >>salida 2>&1; then echo entra; fi
if ls '{runtime}' '{socket}' >/dev/null 2>&1; then echo ve; fi
grep -c opened salida
grep -rl external.sock /proc/net/unix
echo fin"
    );
    let mut tools = Tools::detect().unwrap();
    tools.runtime_dir = base.join("run");
    tools.accounts = base.join("cuentas");
    let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
    let request = RunRequest {
        name: format!("test-{}", id.trim_start_matches('.')),
        job: Job::Command { run: inside },
        mode: stardust_core::PermissionMode::Sandbox,
        worktree,
        repo,
        log_path: base.join("log/salida.log"),
        limits: Limits { memory_mb: 300, max_tasks: 64, timeout_secs: 30, max_log_bytes: 1 << 20 },
        read_only: false,
    };
    let (events, mut seen) = mpsc::channel(64);
    let drain = async { while seen.recv().await.is_some() {} };
    let run = run_with(&tools, request, events, CancellationToken::new());
    let (outcome, ()) = tokio::join!(run, drain);
    match outcome.unwrap() {
        End::Done(said) => assert_eq!(said, "funciona\n0\nfin"),
        other => panic!("{other:?}"),
    }
    assert_eq!(service.runs().len(), 1);
}
