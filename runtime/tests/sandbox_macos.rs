#![cfg(target_os = "macos")]

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Backend, Engine};
use stardust_runtime::{
    Program, Tools, accounts, cleanup_stale,
    git::Repo,
    run::{Job, Limits, Outcome, RunEvent, RunRequest, run_with},
    task::{Output, TaskRequest, run_with as run_task},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn said(error: anyhow::Error) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::En);
    stardust_runtime::problem::explain(&error)
}

struct Fixture {
    _dir: TempDir,
    tools: Tools,
    request: RunRequest,
}

impl Fixture {
    async fn new(job: Job) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=x",
                "-c",
                "user.email=x",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        ] {
            assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
        }
        fs::write(repo.join("untracked"), "secret-content").unwrap();
        let git = Repo::open(&repo, "main").await.unwrap();
        let head = git.head_of("main").await.unwrap();
        let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = RunRequest {
            name: format!("test-{}", id.trim_start_matches('.')),
            job,
            worktree,
            repo,
            log_path: base.join("log/out.log"),
            limits: Limits {
                memory_mb: 300,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
            read_only: false,
        };
        let mut tools = Tools::detect().unwrap();
        let fake = |name: &str| Program { path: base.join(format!("{name}-fake")) };
        tools.claude = fake("claude");
        tools.codex = fake("codex");
        tools.opencode = fake("opencode");
        tools.antigravity = fake("agy");
        tools.runtime_dir = base.join("run");
        fs::create_dir(&tools.runtime_dir).unwrap();
        tools.accounts = base.join("accounts");
        tools.opencode_keys = base.join("opencode.json");
        Self { _dir: dir, tools, request }
    }

    async fn command(run: &str) -> Self {
        Self::new(Job::Command { run: run.into() }).await
    }

    async fn run(&self) -> (Result<String, String>, Vec<RunEvent>) {
        let (result, events) = self.run_with(CancellationToken::new()).await;
        let summary = result.map(|outcome| match outcome {
            Outcome::Done(text) => text,
            other => panic!("{other:?}"),
        });
        (summary, events)
    }

    async fn run_with(
        &self,
        cancel: CancellationToken,
    ) -> (Result<Outcome, String>, Vec<RunEvent>) {
        let (tx, mut rx) = mpsc::channel(64);
        let collect = async {
            let mut events = vec![];
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        };
        let (result, events) =
            tokio::join!(run_with(&self.tools, self.request.clone(), tx, cancel), collect);
        (result.map_err(said), events)
    }
}

fn alive(mark: &str) -> usize {
    let out = Command::new("ps").args(["-axo", "command="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(mark)).count()
}

async fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn macos_hides_secrets_keychain_and_only_writes_worktree() {
    let tools = Tools::detect().unwrap();
    let canary = tempfile::Builder::new().prefix(".stardust-canary-").tempfile_in(&tools.home).unwrap();
    fs::write(canary.path(), "SECRET").unwrap();
    let socket_dir =
        tempfile::Builder::new().prefix("stardust-test-").tempdir_in(&tools.runtime_dir).unwrap();
    let socket = socket_dir.path().join("external.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();

    let mut f = Fixture::command("").await;
    let script = r#"
no() { if eval "$2" >/dev/null 2>&1; then echo "FAIL: $1"; fi; }
yes() { if ! eval "$2" >/dev/null 2>&1; then echo "FAIL: $1"; fi; }
no 'reads canary' "cat '@CANARY'"
no 'reads ~/.ssh' "ls '@HOME/.ssh'"
no 'reads keychain dir' "ls '@HOME/Library/Keychains'"
no 'reads runtime socket' "ls '@SOCKET'"
no 'reads outside dir' "ls '@OUTSIDE'"
no 'writes outside dir' "touch '@OUTSIDE/x'"
no 'writes /private/tmp' "touch /private/tmp/stardust-escape-test"
no 'writes repo' "touch '@REPO/x'"
no 'reads original checkout' "cat '@REPO/untracked'"
no 'writes .git file' 'echo x > .git'
no 'deletes .git file' 'rm -f .git'
yes 'uses git' 'git status && git log -1'
yes 'writes worktree' 'echo done > result'
yes 'uses TMPDIR' 'echo x > "$TMPDIR/x"'
yes 'uses sandbox HOME' 'echo x > "$HOME/x"'
echo ok
"#;
    let run = script
        .replace("@CANARY", canary.path().to_str().unwrap())
        .replace("@HOME", tools.home.to_str().unwrap())
        .replace("@SOCKET", socket.to_str().unwrap())
        .replace("@OUTSIDE", outside.path().to_str().unwrap())
        .replace("@REPO", f.request.repo.to_str().unwrap());
    f.request.job = Job::Command { run };
    let (result, _) = f.run().await;
    assert_eq!(result.unwrap(), "ok");
    assert_eq!(fs::read_to_string(f.request.worktree.join("result")).unwrap(), "done\n");
    assert!(!tools.home.join("x").exists());
}

#[tokio::test]
async fn macos_blocks_loopback_and_allows_published_port() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let host_port = listener.local_addr().unwrap().port();
    let script = format!(
        "python3 -c \"import socket\nfor h in ('127.0.0.1','localhost','::1'):\n \
         try:\n  socket.create_connection((h, {host_port}), 0.5)\n  print('FAIL', h)\n \
         except OSError: pass\nprint('blocked')\""
    );
    let f = Fixture::command(&script).await;
    assert_eq!(f.run().await.0.unwrap(), "blocked");
    assert!(listener.accept().is_err());

    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let req = TaskRequest {
        name: format!("{}-pub", f.request.name),
        command: "python3 -u -m http.server --bind 127.0.0.1 $PORT".into(),
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        port: Some(free),
        limits: f.request.limits,
    };
    let (tx, mut rx) = mpsc::channel::<Output>(4);
    let cancel = CancellationToken::new();
    let drain = async { while rx.recv().await.is_some() {} };
    let probe = async {
        wait_for("published server", || {
            let Ok(mut s) = TcpStream::connect(("127.0.0.1", free)) else { return false };
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
            let mut buf = String::new();
            let _ = s.read_to_string(&mut buf);
            buf.contains("200 OK")
        })
        .await;
        cancel.cancel();
    };
    let (res, (), ()) = tokio::join!(run_task(&f.tools, req, tx, cancel.clone()), drain, probe);
    assert!(res.is_err());
}

#[tokio::test]
async fn macos_kills_process_tree_and_enforces_limits() {
    let pid = std::process::id();
    let mark = format!("71001.{pid}");
    let mut f = Fixture::command(&format!(
        "trap '' TERM HUP; (sleep {mark} &) ; echo ready; sleep {mark}"
    ))
    .await;
    f.request.limits.timeout_secs = 2;
    assert!(f.run().await.0.is_err());
    wait_for("tree cleanup", || alive(&mark) == 0).await;

    let mut f = Fixture::command("python3 -c 'x = bytearray(500 << 20); import time; time.sleep(5)'").await;
    f.request.limits.memory_mb = 128;
    f.request.limits.timeout_secs = 15;
    let err = f.run().await.0.unwrap_err();
    assert!(err.to_lowercase().contains("memory"), "{err}");
}

#[tokio::test]
async fn macos_fails_closed_when_sandbox_cannot_prepare() {
    for broken in ["missing", "false", ".git"] {
        let mut f = Fixture::command("touch RAN").await;
        match broken {
            "missing" => f.tools.sandbox_exec = "/no/such/sandbox-exec".into(),
            "false" => f.tools.sandbox_exec = "/usr/bin/false".into(),
            _ => {
                fs::remove_file(f.request.worktree.join(".git")).unwrap();
                std::os::unix::fs::symlink("/etc/hosts", f.request.worktree.join(".git")).unwrap();
            }
        }
        assert!(f.run().await.0.is_err(), "{broken}");
        assert!(!f.request.worktree.join("RAN").exists(), "{broken}");
    }
    let f = Fixture::command("true").await;
    cleanup_stale(&f.tools).unwrap();
}

#[tokio::test]
async fn macos_agent_gets_isolated_account_and_syncs_credentials() {
    let f = Fixture::new(Job::Agent {
        prompt: "hi".into(),
        engine: Engine::default(),
        may_ask: false,
    })
    .await;
    let script = r#"#!/bin/sh
cd "$CLAUDE_CONFIG_DIR"
echo "$(cat .credentials.json) renewed" > nueva && mv nueva .credentials.json
echo bad > hooks/evil
(echo x > settings.json) 2>/dev/null && echo FAIL_SETTINGS >&2
echo '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#;
    fs::write(&f.tools.claude.path, script).unwrap();
    fs::set_permissions(&f.tools.claude.path, fs::Permissions::from_mode(0o755)).unwrap();
    accounts::login(&f.tools, Backend::Claude, &[]).unwrap();
    fs::write(f.tools.accounts.join("claude/.claude/.credentials.json"), "SESSION").unwrap();
    assert_eq!(f.run().await.0.unwrap(), "done");
    assert_eq!(
        fs::read_to_string(f.tools.accounts.join("claude/.claude/.credentials.json")).unwrap(),
        "SESSION renewed\n"
    );
    assert!(!f.tools.accounts.join("claude/.claude/hooks/evil").exists());
}
