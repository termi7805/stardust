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
    Backend,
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

const MIXED: &str = r#"
"$CODEX" "$CODEX.sh" exec one &
"$CODEX" "$CODEX.sh" exec two &
wait
read -r _
read -r _
"#;

const CODEX: &str = r#"
tell() {
    printf '{"session_id":"%s","cwd":"/","transcript_path":null,"hook_event_name":"%s","model":"gpt-6-sol","prompt":"SECRET","tool_name":"Bash","tool_input":{"command":"SECRET"},"status":"%s","error":"usage limit SECRET"}' "$2" "$1" "$3" |
        "$STARDUST" hook codex || echo failed
}
for moment in SessionStart UserPromptSubmit PreToolUse; do tell $moment "$2"; done
[ "$2" = two ] && tell PostModelRequest "$2" failed
[ "$2" = one ] && tell PostModelRequest "$2" completed && tell Stop "$2"
tell SessionEnd "$2"
"#;

const ANTIGRAVITY: &str = r#"
tell() {
    printf '{"conversationId":"%s","rootConversationId":"c1","cwd":"/","hookEventName":"%s","modelName":"gemini","lastUserInput":"SECRET","toolCall":{"name":"run_command","args":{"CommandLine":"SECRET"}},%s}' "$2" "$1" "$3" |
        "$STARDUST" hook agy $$ || echo failed
}
tell PreInvocation c1 '"invocationNum":0'
tell PreToolUse c1 '"stepIdx":2'
tell PreInvocation c2 '"invocationNum":0'
read -r _
tell Stop c1 '"terminationReason":"ERROR","error":"SECRET, Status: RESOURCE_EXHAUSTED, SECRET","fullyIdle":true'
"#;

const SERVE: &str = r#"
tell() {
    printf '{"event":"%s","at":%s,"session":"%s","folder":"%s","server":%s,"shared":true,"asked":true,"typed":false,"prompt":"%s","answer":"SECRET","name":"shell","error":"provider.auth"}' "$1" "$(date +%s%3N)" "$2" "$PWD" $$ "$3" |
        "$STARDUST" hook opencode || echo failed
}
read -r _
tell started one 'SECRET one'
tell started two 'SECRET two'
tell started three 'nobody asked'
tell tool one
tell step two 'SECRET two'
tell succeeded one
read -r _
tell failed two
"#;

const ALONE: &str = r#"
parent() { sed -n 's/^PPid:[[:space:]]*//p' /proc/$$/status; }
while [ "$(parent)" = $PPID ] && [ "$(cat /proc/$PPID/comm)" = setsid ]; do sleep 0.01; done
exec /bin/sh "$@"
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
        fs::write(dir.path().join("mixed.sh"), MIXED).unwrap();
        fs::write(dir.path().join("codex.sh"), CODEX).unwrap();
        fs::copy(fs::canonicalize("/bin/sh").unwrap(), dir.path().join("codex")).unwrap();
        Self { dir, daemon: None }
    }

    fn command(&self, program: &str) -> Command {
        let (mut command, dir) = (Command::new(program), self.dir.path());
        command
            .env("HOME", dir.join("home"))
            .env("XDG_RUNTIME_DIR", dir.join("run"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("CODEX", dir.join("codex"))
            .env("STARDUST", env!("CARGO_BIN_EXE_stardust"));
        command
    }

    fn open(&mut self) {
        let mut daemon = self.command(env!("CARGO_BIN_EXE_stardustd"));
        self.daemon = Some(daemon.stdin(Stdio::null()).spawn().unwrap());
        let path = socket_path(&self.dir.path().join("run"));
        until("arranca", || UnixStream::connect(&path).is_ok());
    }

    fn factory(&self, script: &str) -> Child {
        let mut factory = self.command("setsid");
        factory.args(["--fork", "/bin/sh", "-c", ALONE, "sh"]).arg(self.dir.path().join(script));
        factory.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    }

    fn antigravity(&self) -> Child {
        let dir = self.dir.path();
        std::os::unix::fs::symlink("/bin/sh", dir.join("agy")).unwrap();
        fs::write(dir.join("agent.sh"), ANTIGRAVITY).unwrap();
        fs::write(dir.join("factory.sh"), "\"$0.d/agy\" \"$0.d/agent.sh\" -p SECRET\n:\n").unwrap();
        std::os::unix::fs::symlink(dir, dir.join("factory.sh.d")).unwrap();
        self.factory("factory.sh")
    }

    fn opencode(&self) -> (Child, Child) {
        let dir = &self.dir.path().join("work");
        fs::create_dir(dir).unwrap();
        std::os::unix::fs::symlink("/bin/sh", dir.join("opencode")).unwrap();
        fs::write(dir.join("run"), "read -r _ < \"$0.$2\"\n").unwrap();
        fs::write(dir.join("serve"), SERVE).unwrap();
        let many = "for n in one two; do mkfifo run.$n; ./opencode run SECRET $n & done\nwait\n";
        fs::write(dir.join("factory.sh"), many).unwrap();
        let mut serve = self.command("./opencode");
        serve.arg("serve").current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut factory = self.command("setsid");
        factory.args(["--fork", "/bin/sh", "-c", ALONE, "sh", "./factory.sh"]);
        factory.current_dir(dir).stdin(Stdio::null());
        (serve.spawn().unwrap(), factory.spawn().unwrap())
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
    finish(service.factory("factory.sh"));
}

#[test]
fn a_run_appears_under_its_program_and_does_not_outlive_its_process() {
    let mut service = Service::closed();
    service.open();
    let mut factory = service.factory("factory.sh");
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
fn the_codex_runs_of_a_program_are_together_and_say_how_they_ended() {
    let mut service = Service::closed();
    service.open();
    let factory = service.factory("mixed.sh");
    let group = service.until("acaban las dos", |g| g.runs.len() == 2 && !g.open());
    assert_eq!(group.origin.program.as_deref(), Some("mixed.sh"));
    let run = |session: &str| group.runs.iter().find(|run| run.session == session).unwrap();
    let (one, two) = (run("one"), run("two"));
    assert!([one, two].iter().all(|run| run.backend == Backend::Codex && run.headless));
    assert_eq!((one.state, two.state), (State::Done, State::Failed));
    assert_eq!(two.error.as_deref(), Some("rate_limit"));
    until("se guarda", || holds(&service.dir.path().join("data"), "mixed.sh"));
    assert!(!holds(&service.dir.path().join("data"), "SECRET"));
    service.ask(protocol::Command::ForgetWatched {
        only_texts: false,
        backend: Some(Backend::Claude),
    });
    assert_eq!(service.groups().len(), 1, "solo se olvida el agente que se apaga");
    finish(factory);
}

#[test]
fn a_run_of_antigravity_is_followed_until_its_process_ends() {
    let mut service = Service::closed();
    service.open();
    let mut factory = service.antigravity();
    let group = service.until("aparece", |g| !g.runs[0].subagents.is_empty());
    assert_eq!(group.origin.program.as_deref(), Some("factory.sh"));
    let [run] = &group.runs[..] else { panic!("una sola ejecución") };
    assert_eq!(
        (run.backend, run.state, run.headless),
        (Backend::Antigravity, State::Working, true)
    );
    assert_eq!((run.session.as_str(), run.model.as_deref()), ("c1", Some("gemini")));
    assert_eq!(run.tools, [("run_command".to_owned(), 1)]);
    factory.stdin.take().unwrap().write_all(b"\n").unwrap();
    let output = factory.wait_with_output().unwrap();
    assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    let group = service.until("termina", |g| !g.open());
    let run = &group.runs[0];
    assert_eq!((run.state, run.error.as_deref()), (State::Failed, Some("rate_limit")));
    assert!(run.subagents[0].ended_at.is_some());
    until("se guarda", || holds(&service.dir.path().join("data"), "factory.sh"));
    assert!(!holds(&service.dir.path().join("data"), "SECRET"));
}

#[test]
fn the_runs_that_opencode_leaves_to_its_service_are_under_their_program() {
    let mut service = Service::closed();
    service.open();
    let (mut serve, mut factory) = service.opencode();
    let work = |pid: u32| fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let clients = || {
        let all = fs::read_dir("/proc").unwrap().flatten();
        let pids = all.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        let own = service.dir.path().join("work").canonicalize().unwrap();
        pids.filter(|pid| {
            work(*pid).starts_with(b"./opencode\0run\0")
                && fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|at| at == own)
        })
        .count()
    };
    until("arrancan los clientes", || clients() == 2);
    serve.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    let group = service.until("acaba una", |g| g.runs.iter().any(|run| run.state == State::Done));
    assert_eq!(group.origin.program.as_deref(), Some("factory.sh"));
    let run = |group: &Group, session: &str| {
        group.runs.iter().find(|run| run.session == session).unwrap().clone()
    };
    let two = run(&group, "two");
    assert_eq!((group.runs.len(), two.headless, two.state), (2, true, State::Working));
    assert_eq!((two.model.as_deref(), &two.prompt), (Some("shell"), &None));
    assert_eq!(run(&group, "one").tools, [("shell".to_owned(), 1)]);
    for name in ["one", "two"] {
        fs::write(service.dir.path().join("work").join(format!("run.{name}")), "\n").unwrap();
    }
    assert!(factory.wait().unwrap().success());
    until("acaban los clientes", || clients() == 0);
    serve.stdin.take().unwrap().write_all(b"\n").unwrap();
    let output = serve.wait_with_output().unwrap();
    assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    let group = service.until("acaba la otra", |g| !g.open());
    let two = run(&group, "two");
    assert_eq!((two.state, two.error.as_deref()), (State::Failed, Some("authentication_failed")));
    assert_eq!(service.groups().len(), 1, "lo que nadie pidió no se enseña");
    until("se guarda", || holds(&service.dir.path().join("data"), "factory.sh"));
    assert!(!holds(&service.dir.path().join("data"), "SECRET"));
}

#[test]
fn texts_are_kept_only_while_the_person_wants_them() {
    let mut service = Service::closed();
    let state = service.dir.path().join("state/stardust");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("app.json"), r#"{"watch_texts": true}"#).unwrap();
    service.open();
    let factory = service.factory("factory.sh");
    service.until("trae el prompt", |g| g.runs[0].prompt.as_deref() == Some("SECRET"));
    service.ask(protocol::Command::ForgetWatched { only_texts: true, backend: None });
    let group = service.groups().remove(0);
    assert_eq!(group.runs[0].prompt, None);
    finish(factory);
}
