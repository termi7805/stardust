#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use stardust_core::{
    protocol::{self, Reply, Request, ServerMessage},
    watch::{Group, State, socket_path},
};

const FACTORY: &str = r#"
sleep 60 &
claude=$!
tell() {
    printf '{"session_id":"s1","cwd":"/","transcript_path":"/t","hook_event_name":"%s","prompt":"SECRET","tool_name":"Bash","tool_input":{"command":"SECRET"},"agent_type":"reviewer"}' "$1" |
        CLAUDE_PID=$claude CLAUDE_CODE_ENTRYPOINT=sdk-cli "$STARDUST" hook || echo failed
}
for moment in SessionStart UserPromptSubmit PreToolUse; do tell $moment; done
read -r _
kill -9 $claude
read -r _
"#;

struct Service {
    dir: tempfile::TempDir,
    daemon: Option<Child>,
}

impl Service {
    fn closed() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        for name in ["run", "home"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        fs::set_permissions(dir.path().join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.path().join("factory.sh"), FACTORY).unwrap();
        Self { dir, daemon: None }
    }

    fn command(&self, program: &str) -> Command {
        let (mut command, dir) = (Command::new(program), self.dir.path());
        command
            .env("HOME", dir.join("home"))
            .env("XDG_RUNTIME_DIR", dir.join("run"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("STARDUST", env!("CARGO_BIN_EXE_stardust"));
        command
    }

    fn open(&mut self) {
        let mut daemon = self.command(env!("CARGO_BIN_EXE_stardustd"));
        self.daemon = Some(daemon.stdin(Stdio::null()).spawn().unwrap());
        let path = socket_path(&self.dir.path().join("run"));
        until("arranca", || UnixStream::connect(&path).is_ok());
    }

    fn factory(&self) -> Child {
        let mut factory = self.command("setsid");
        factory.args(["--fork", "/bin/sh"]).arg(self.dir.path().join("factory.sh"));
        factory.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    }

    fn ask(&self, command: protocol::Command) -> Reply {
        let path = protocol::socket_path(&self.dir.path().join("run"));
        let mut stream = UnixStream::connect(path).unwrap();
        writeln!(stream, "{}", serde_json::to_string(&Request { id: 1, command }).unwrap())
            .unwrap();
        for line in BufReader::new(stream).lines() {
            if let ServerMessage::Reply { result, .. } =
                serde_json::from_str(&line.unwrap()).unwrap()
            {
                return result.unwrap();
            }
        }
        panic!("sin respuesta");
    }

    fn groups(&self) -> Vec<Group> {
        match self.ask(protocol::Command::Subscribe) {
            Reply::State { watched, .. } => watched,
            other => panic!("{other:?}"),
        }
    }

    fn until(&self, what: &str, done: impl Fn(&Group) -> bool) -> Group {
        let mut found = None;
        until(what, || {
            found = self.groups().into_iter().find(&done);
            found.is_some()
        });
        found.unwrap()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(40), "no llegó: {what}");
        sleep(Duration::from_millis(50));
    }
}

fn holds(folder: &Path, text: &str) -> bool {
    fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).any(|path| {
        match path.is_dir() {
            true => holds(&path, text),
            false => fs::read(&path)
                .unwrap_or_default()
                .windows(text.len())
                .any(|w| w == text.as_bytes()),
        }
    })
}

fn finish(mut factory: Child) {
    factory.stdin.take().unwrap().write_all(b"\n\n").unwrap();
    let output = factory.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty() && output.stderr.is_empty(), "{output:?}");
}

#[test]
fn with_stardust_closed_the_hook_is_quiet_and_quick() {
    let service = Service::closed();
    let start = Instant::now();
    let mut hook = service.command(env!("CARGO_BIN_EXE_stardust"));
    let mut hook = hook.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let open = hook.stdin.take().unwrap();
    let output = hook.wait_with_output().unwrap();
    assert!(output.status.success() && output.stdout.is_empty());
    assert!(start.elapsed() < Duration::from_secs(5), "no espera a quien no acaba de hablar");
    drop(open);
    finish(service.factory());
}

#[test]
fn a_run_appears_under_its_program_and_does_not_outlive_its_process() {
    let mut service = Service::closed();
    service.open();
    let mut factory = service.factory();
    let group = service.until("aparece", |g| g.runs.iter().any(|run| !run.tools.is_empty()));
    assert_eq!(group.origin.program.as_deref(), Some("factory.sh"));
    let [run] = &group.runs[..] else { panic!("una sola ejecución") };
    assert!(run.headless && run.state == State::Working);
    assert_eq!((run.agent.as_deref(), &run.prompt), (Some("reviewer"), &None));
    factory.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    let group = service.until("se da por cortada", |g| !g.open());
    assert_eq!(group.runs[0].state, State::Cut);
    until("se guarda", || holds(&service.dir.path().join("data"), "factory.sh"));
    assert!(!holds(&service.dir.path().join("data"), "SECRET"));
    finish(factory);
    service.ask(protocol::Command::ForgetWatched { only_texts: false, backend: None });
    assert!(service.groups().is_empty());
}

#[test]
fn texts_are_kept_only_while_the_person_wants_them() {
    let mut service = Service::closed();
    let state = service.dir.path().join("state/stardust");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("app.json"), r#"{"watch_texts": true}"#).unwrap();
    service.open();
    let factory = service.factory();
    service.until("trae el prompt", |g| g.runs[0].prompt.as_deref() == Some("SECRET"));
    service.ask(protocol::Command::ForgetWatched { only_texts: true, backend: None });
    let group = service.groups().remove(0);
    assert_eq!(group.runs[0].prompt, None);
    finish(factory);
}
