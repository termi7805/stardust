#![cfg(target_os = "macos")]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use stardust_core::{
    Engine, PermissionMode, Place, ProjectDefaults, SessionId, TaskKind,
    protocol::{self, Reply, Request, ServerMessage},
    run::RunId,
};
use stardust_system::link;
use tempfile::TempDir;

const FINDER: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const GH: &str = r#"#!/bin/sh
command -v brew >/dev/null || exit 1
echo '{"title":"From Finder","body":"","html_url":"https://github.com/ana/shop/issues/7"}'
"#;
const AGENT: &str = r#"#!/bin/sh
while read -r line; do
  case "$line" in *control_request*) continue;; esac
  echo '{"type":"system","subtype":"init","session_id":"20ae039a-cb6a-409e-9d70-ef825d042228","model":"fake"}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"hello","total_cost_usd":0}'
done
"#;

struct Mac {
    dir: TempDir,
    daemon: Child,
}

impl Mac {
    fn new() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let home = dir.path().join("home");
        let node = home.join(".nvm/versions/node/v20.4.0/bin");
        for (folder, name, text) in [
            (home.join(".local/bin"), "claude", AGENT),
            (home.join(".local/bin"), "gh", GH),
            (node.clone(), "node", "#!/bin/sh\necho the node of nvm\n"),
            (node, "npm", "#!/usr/bin/env node\n"),
        ] {
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(name), text).unwrap();
            fs::set_permissions(folder.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::create_dir(home.join(".nvm/alias")).unwrap();
        fs::write(home.join(".nvm/alias/default"), "20\n").unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-q", "--allow-empty", "-mx"],
            &["remote", "add", "origin", "https://github.com/ana/shop.git"],
        ] {
            assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
        }
        let mut login = Self::program(env!("CARGO_BIN_EXE_stardust"), &home);
        login.args(["login", "claude", "--api-key"]).stdin(Stdio::piped()).stdout(Stdio::null());
        let mut login = login.spawn().unwrap();
        login.stdin.take().unwrap().write_all(b"not-a-real-key\n").unwrap();
        assert!(login.wait().unwrap().success());
        let daemon = Self::program(env!("CARGO_BIN_EXE_stardustd"), &home).spawn().unwrap();
        let mac = Self { dir, daemon };
        until("the service starts", || link::connect(&mac.socket()).is_ok());
        mac
    }

    fn program(path: &str, home: &Path) -> Command {
        let mut command = Command::new(path);
        command.env_clear().env("HOME", home).env("PATH", FINDER).env("SHELL", "/bin/zsh");
        command.env("STARDUST_RESERVE_MB", "64").env("STARDUST_NODE_MB", "256");
        command.current_dir("/").stdin(Stdio::null());
        command
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn socket(&self) -> PathBuf {
        protocol::socket_path(&self.dir.path().join("home/Library/Application Support"))
    }

    fn ask(&self, command: protocol::Command) -> Reply {
        let mut stream = link::connect(&self.socket()).unwrap();
        writeln!(stream, "{}", serde_json::to_string(&Request { id: 1, command }).unwrap())
            .unwrap();
        for line in BufReader::new(stream).lines() {
            let message = serde_json::from_str(&line.unwrap()).unwrap();
            if let ServerMessage::Reply { result, .. } = message {
                return result.unwrap_or_else(|failure| panic!("{failure:?}"));
            }
        }
        panic!("no answer");
    }

    fn open(&self, mode: PermissionMode) -> SessionId {
        let opened = self.ask(protocol::Command::Open {
            place: Place::Folder { repo: self.repo() },
            base: None,
            new_worktree: false,
            engine: Engine::default(),
            text: "hello".into(),
            files: vec![],
            mode: Some(mode),
        });
        match opened {
            Reply::Created { run: RunId::Session(id) } => id,
            other => panic!("{other:?}"),
        }
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "it did not happen: {what}");
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_programs_of_the_person_are_found_in_every_mode() {
    let mac = Mac::new();
    let issue = mac.ask(protocol::Command::ReadIssue { repo: mac.repo(), number: 7 });
    assert!(matches!(issue, Reply::Issue { title, .. } if title == "From Finder"));
    let repo = mac.repo();
    let created = mac.ask(protocol::Command::CreateProject { name: "shop".into(), repo });
    let Reply::ProjectCreated { project } = created else { panic!("{created:?}") };
    let start = "{ npm; command -v gh brew git; echo end; } > found 2>&1";
    let defaults = ProjectDefaults { start: start.into(), ..Default::default() };
    mac.ask(protocol::Command::UpdateProject { project, name: "shop".into(), defaults });
    for mode in PermissionMode::ALL {
        let session = mac.open(mode);
        let file = mac.repo().join("found");
        mac.ask(protocol::Command::StartTask {
            session,
            kind: TaskKind::Start,
            command: start.into(),
        });
        let read = || fs::read_to_string(&file).unwrap_or_default();
        until(&format!("{mode:?} runs the command"), || read().contains("end"));
        let found = read();
        eprintln!("{mode:?}:\n{found}");
        assert!(found.starts_with("the node of nvm\n"), "{mode:?}: {found}");
        for name in ["/.local/bin/gh", "/bin/brew", "/git"] {
            assert!(found.lines().any(|line| line.ends_with(name)), "{mode:?} {name}: {found}");
        }
        fs::remove_file(&file).unwrap();
    }
}
