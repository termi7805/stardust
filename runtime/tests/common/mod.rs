#![allow(dead_code)]

use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use stardust_core::{Backend, PermissionMode};
use stardust_runtime::{
    ISOLATES, Program, Tools, accounts,
    git::Repo,
    run::{Job, Limits, Outcome, RunEvent, RunRequest, run_with},
    task::{Output, TaskRequest},
};
use stardust_system::files;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const MODE: PermissionMode = match ISOLATES {
    true => PermissionMode::Sandbox,
    false => PermissionMode::FullAccess,
};

pub fn scratch() -> std::path::PathBuf {
    let chosen = std::env::var_os("STARDUST_TEST_DIR");
    chosen.map_or_else(|| env!("CARGO_TARGET_TMPDIR").into(), Into::into)
}

pub fn said(error: anyhow::Error) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    stardust_runtime::problem::explain(&error)
}

pub struct Fixture {
    _dir: TempDir,
    pub tools: Tools,
    pub request: RunRequest,
}

impl Fixture {
    pub async fn new(job: Job) -> Self {
        let dir = tempfile::tempdir_in(scratch()).unwrap();
        let base = files::real(dir.path()).unwrap();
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
        fs::write(repo.join("suelto"), "contenido").unwrap();
        let git = Repo::open(&repo, "main").await.unwrap();
        let head = git.head_of("main").await.unwrap();
        let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = RunRequest {
            name: format!("test-{}", id.trim_start_matches('.')),
            job,
            mode: MODE,
            worktree,
            repo,
            log_path: base.join("log/salida.log"),
            limits: Limits {
                memory_mb: if cfg!(windows) { 512 } else { 300 },
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
            read_only: false,
        };
        let mut tools = Tools::detect().unwrap();
        let fake = |name: &str| {
            let suffix = if cfg!(windows) { "-falso.cmd" } else { "-falso" };
            Program { path: base.join(format!("{name}{suffix}")) }
        };
        tools.claude = fake("claude");
        tools.codex = fake("codex");
        tools.opencode = fake("opencode");
        tools.antigravity = fake("agy");
        tools.runtime_dir = base.join("run");
        fs::create_dir(&tools.runtime_dir).unwrap();
        tools.accounts = base.join("cuentas");
        tools.opencode_keys = base.join("opencode.json");
        Self { _dir: dir, tools, request }
    }

    pub async fn command(run: &str) -> Self {
        Self::new(Job::Command { run: run.into() }).await
    }

    #[cfg(unix)]
    pub async fn agent(script: &str) -> Self {
        let f = Self::new(Job::Agent {
            prompt: "haz\nalgo".into(),
            engine: Default::default(),
            may_ask: false,
        })
        .await;
        write_unix_agent(&f.tools.claude.path, script);
        accounts::login(&f.tools, Backend::Claude, &[]).unwrap();
        fs::write(f.account("claude/.claude/.credentials.json"), "SESION").unwrap();
        f
    }

    #[cfg(windows)]
    pub async fn agent_ps(script: &str) -> Self {
        let f = Self::new(Job::Agent {
            prompt: "haz\nalgo".into(),
            engine: Default::default(),
            may_ask: false,
        })
        .await;
        write_win_agent(&f.tools.claude.path, script);
        accounts::login(&f.tools, Backend::Claude, &[]).unwrap();
        fs::write(f.account("claude/.claude/.credentials.json"), "SESION").unwrap();
        f
    }

    pub fn own(&self, name: &str) -> PathBuf {
        self.request.log_path.parent().unwrap().with_file_name(name)
    }

    pub fn account(&self, path: &str) -> PathBuf {
        self.tools.accounts.join(path)
    }

    pub async fn run(&self) -> (Result<String, String>, Vec<RunEvent>) {
        let (result, events) = self.run_with(CancellationToken::new()).await;
        let summary = result.map(|outcome| match outcome {
            Outcome::Done(text) => text,
            other => panic!("{other:?}"),
        });
        (summary, events)
    }

    pub async fn run_with(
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

    pub fn leftovers(&self) -> usize {
        let folder = if ISOLATES { "stardust-sandbox" } else { "stardust-direct" };
        fs::read_dir(self.tools.runtime_dir.join(folder)).unwrap().count()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(&self.request.log_path).unwrap()
    }
}

#[cfg(unix)]
pub fn write_unix_agent(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(windows)]
pub fn write_win_agent(cmd_path: &Path, ps_script: &str) {
    let ps_path = cmd_path.with_extension("ps1");
    let ps_name = ps_path.file_name().unwrap().to_str().unwrap();
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(ps_script.as_bytes());
    fs::write(&ps_path, bytes).unwrap();
    fs::write(
        cmd_path,
        format!("@ECHO off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"%~dp0\\{ps_name}\" %*\r\n"),
    )
    .unwrap();
}

#[cfg(windows)]
#[allow(dead_code)]
pub fn through_node(cmd_path: &Path) {
    let name = cmd_path.file_stem().unwrap().to_str().unwrap();
    let launcher = format!(
        "const {{ spawnSync }} = require('child_process');\n\
         const script = require('path').join(__dirname, '{name}.ps1');\n\
         const args = ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', script];\n\
         process.exit(spawnSync('powershell.exe', args, {{ stdio: 'inherit' }}).status ?? 1);\n"
    );
    fs::write(cmd_path.with_extension("js"), launcher).unwrap();
    fs::write(cmd_path, format!("@ECHO off\r\nnode \"%~dp0\\{name}.js\" %*\r\n")).unwrap();
}

pub async fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(20), "no llegó: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn task(f: &Fixture, command: &str, port: Option<u16>) -> TaskRequest {
    TaskRequest {
        name: format!("{}-tarea", f.request.name),
        command: command.into(),
        mode: MODE,
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        port,
        limits: f.request.limits,
    }
}

pub async fn follow(mut output: mpsc::Receiver<Output>) -> Vec<String> {
    let mut lines = vec![];
    while let Some(output) = output.recv().await {
        lines.extend(output.lines);
    }
    lines
}

pub fn answer_http(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.write_all(b"GET / HTTP/1.0\r\n\r\n");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer.contains("200 OK")
}
