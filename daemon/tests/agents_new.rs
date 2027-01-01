use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use stardust_core::{
    Engine, PermissionMode, Place,
    protocol::{self, Reply, Request, ServerMessage},
    run::RunId,
};
use stardust_system::{
    link,
    meter::{Agents, Meter},
};
use tempfile::TempDir;

#[cfg(unix)]
const AGENT: &str = r#"#!/bin/sh
case $(uname) in Darwin) usual=/tmp;; *) usual=${TMPDIR:-/tmp};; esac
mkdir -p "${CLAUDE_CODE_TMPDIR:-$usual}/claude-$(id -u)" || exit 1
while read -r line; do
  case "$line" in
    *control_request*) continue;;
    *spend*) awk 'BEGIN { x = "x"; while (n++ < 26) x = x x; while ((getline y < "stop") < 0); }' & wait;;
  esac
  echo '{"type":"system","subtype":"init","session_id":"20ae039a-cb6a-409e-9d70-ef825d042228","model":"fake"}'
  echo '{"type":"stream_event","event":{"delta":{"text":"hello from the agent"}}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"hello from the agent","total_cost_usd":0}'
done
"#;

#[cfg(windows)]
const AGENT: &str = r#"
while ($null -ne ($line = [Console]::In.ReadLine())) {
  if ($line.Contains('control_request')) { continue }
  if ($line.Contains('spend')) {
    $null | & powershell -NoProfile -Command '$held = [byte[]]::new(67108864); while (-not (Test-Path stop)) {}'
  }
  [Console]::Out.WriteLine('{"type":"system","subtype":"init","session_id":"20ae039a-cb6a-409e-9d70-ef825d042228","model":"fake"}')
  [Console]::Out.WriteLine('{"type":"stream_event","event":{"delta":{"text":"hello from the agent"}}}')
  [Console]::Out.WriteLine('{"type":"result","subtype":"success","is_error":false,"result":"hello from the agent","total_cost_usd":0}')
}
"#;

struct Computer {
    dir: TempDir,
    daemon: Option<Child>,
}

impl Computer {
    fn new() -> Self {
        let place = if cfg!(target_os = "macos") { "/tmp" } else { env!("CARGO_TARGET_TMPDIR") };
        let dir = tempfile::tempdir_in(place).unwrap();
        for name in ["home/.local/bin", "run", "data", "state", "repo"] {
            fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        let bin = dir.path().join("home/.local/bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let only_me = fs::Permissions::from_mode(0o700);
            fs::set_permissions(dir.path().join("run"), only_me.clone()).unwrap();
            fs::write(bin.join("claude"), AGENT).unwrap();
            fs::set_permissions(bin.join("claude"), only_me).unwrap();
        }
        #[cfg(windows)]
        {
            fs::write(bin.join("claude.ps1"), AGENT).unwrap();
            let run =
                "@powershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0claude.ps1\"\r\n";
            fs::write(bin.join("claude.cmd"), run).unwrap();
        }
        let computer = Self { dir, daemon: None };
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-q", "--allow-empty", "-mx"],
        ] {
            let mut git = Command::new("git");
            git.args(args).current_dir(computer.repo());
            assert!(computer.here(&mut git).status().unwrap().success());
        }
        computer
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn here<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        let at = |name: &str| self.dir.path().join(name);
        command
            .env("HOME", at("home"))
            .env("USERPROFILE", at("home"))
            .env("LOCALAPPDATA", at("data"))
            .env("XDG_RUNTIME_DIR", at("run"))
            .env("XDG_DATA_HOME", at("data"))
            .env("XDG_STATE_HOME", at("state"))
    }

    fn sign_in(&self) {
        let mut login = Command::new(env!("CARGO_BIN_EXE_stardust"));
        self.here(&mut login).args(["login", "claude", "--api-key"]).stdin(Stdio::piped());
        let mut login = login.stdout(Stdio::null()).spawn().unwrap();
        login.stdin.take().unwrap().write_all(b"not-a-real-key\n").unwrap();
        assert!(login.wait().unwrap().success());
    }

    fn start(&mut self) {
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_stardustd"));
        self.daemon = Some(self.here(&mut daemon).stdin(Stdio::null()).spawn().unwrap());
        let socket = self.socket();
        until("the service starts", || link::connect(&socket).is_ok());
    }

    fn socket(&self) -> PathBuf {
        let base: &Path = match () {
            () if cfg!(windows) => "data".as_ref(),
            () if cfg!(target_os = "macos") => "home/Library/Application Support".as_ref(),
            () => "run".as_ref(),
        };
        protocol::socket_path(&self.dir.path().join(base))
    }

    fn ask(&self, command: protocol::Command) -> Reply {
        let mut stream = link::connect(&self.socket()).unwrap();
        let request = serde_json::to_string(&Request { id: 1, command }).unwrap();
        writeln!(stream, "{request}").unwrap();
        for line in BufReader::new(stream).lines() {
            let message = serde_json::from_str(&line.unwrap()).unwrap();
            if let ServerMessage::Reply { result, .. } = message {
                return result.unwrap_or_else(|failure| panic!("{failure:?}"));
            }
        }
        panic!("no answer");
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        if let Some(daemon) = &mut self.daemon {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "it did not happen: {what}");
        sleep(Duration::from_millis(50));
    }
}

fn works_here(mode: PermissionMode) -> bool {
    mode != PermissionMode::Sandbox || cfg!(target_os = "macos")
}

impl Computer {
    fn open(&self, mode: PermissionMode, text: &str) -> RunId {
        let opened = self.ask(protocol::Command::Open {
            place: Place::Folder { repo: self.repo() },
            base: None,
            new_worktree: false,
            engine: Engine::default(),
            text: text.into(),
            files: vec![],
            mode: Some(mode),
        });
        let Reply::Created { run } = opened else { panic!("{opened:?}") };
        run
    }

    fn until_it_answers(&self, mode: PermissionMode, run: RunId) {
        let mut seen = String::new();
        until(&format!("{mode:?} ends its turn"), || {
            let Reply::State { runs, .. } = self.ask(protocol::Command::Subscribe) else {
                panic!("no state");
            };
            let found = runs.iter().find(|outline| outline.run.id() == run).unwrap();
            seen = serde_json::to_string(found).unwrap();
            seen.contains("\"outcome\"")
        });
        assert!(seen.contains("\"model\":\"fake\""), "{mode:?}: {seen}");
        assert!(seen.contains("\"outcome\":\"done\""), "{mode:?}: {seen}");
    }
}

#[test]
fn an_agent_starts_and_answers_in_every_mode_of_this_system() {
    let mut computer = Computer::new();
    computer.sign_in();
    computer.start();
    for mode in PermissionMode::ALL.into_iter().filter(|mode| works_here(*mode)) {
        let run = computer.open(mode, "hello");
        computer.until_it_answers(mode, run);
    }
}

#[test]
fn what_the_agents_spend_is_read_in_every_mode_while_they_work() {
    let mut computer = Computer::new();
    computer.sign_in();
    computer.start();
    let mut stream = link::connect(&computer.socket()).unwrap();
    stream.read_exact(&mut [0]).unwrap();
    let service = link::service(&stream);
    assert_eq!(service, Some(computer.daemon.as_ref().unwrap().id()));
    let mut meter = Meter::default();
    let mut read = || meter.read(service).unwrap().agents.unwrap();

    let own = computer.dir.path().join("own");
    fs::create_dir(&own).unwrap();
    let name = if cfg!(windows) { "claude.cmd" } else { "claude" };
    let mut person = Command::new(computer.dir.path().join("home/.local/bin").join(name));
    let person = person.current_dir(&own).stdin(Stdio::piped()).stdout(Stdio::null());
    let mut person = person.spawn().unwrap();
    writeln!(person.stdin.take().unwrap(), "spend").unwrap();
    for _ in 0..10 {
        assert_eq!(read(), Agents::default(), "the agent of the person is not ours");
        sleep(Duration::from_millis(200));
    }
    fs::write(own.join("stop"), "").unwrap();
    person.wait().unwrap();

    for mode in PermissionMode::ALL.into_iter().filter(|mode| works_here(*mode)) {
        let before = read().us;
        let run = computer.open(mode, "spend");
        let mut last = before;
        until(&format!("{mode:?} is seen working"), || {
            let now = read();
            assert!(now.us >= last, "{mode:?} went back from {last} to {}", now.us);
            last = now.us;
            println!("DIAG {mode:?} {:?} {now:?}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 1000000);
            now.mb >= 64 && now.us >= before + 500_000
        });
        fs::write(computer.repo().join("stop"), "").unwrap();
        computer.until_it_answers(mode, run);
        computer.ask(protocol::Command::Delete { run });
        until(&format!("{mode:?} is gone"), || {
            let now = read();
            assert!(now.us >= last, "{mode:?} went back from {last} to {}", now.us);
            last = now.us;
            now.mb == 0
        });
        fs::remove_file(computer.repo().join("stop")).unwrap();
    }
}
