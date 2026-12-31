#![cfg(windows)]

use std::{
    fs,
    net::TcpListener,
    process::Command,
    time::{Duration, Instant},
};

use stardust_runtime::{
    Program, Tools, cleanup_stale,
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
                memory_mb: 512,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
            read_only: false,
        };
        let mut tools = Tools::detect().unwrap();
        let fake = |name: &str| Program { path: base.join(format!("{name}-fake.cmd")) };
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

#[tokio::test]
async fn windows_hides_user_profile_and_only_writes_worktree() {
    let tools = Tools::detect().unwrap();
    let canary = tempfile::Builder::new().prefix(".stardust-canary-").tempfile_in(&tools.home).unwrap();
    fs::write(canary.path(), "SECRET").unwrap();
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();

    let script = format!(
        "$err = @()\n\
         try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'canary' }} catch {{}}\n\
         try {{ Get-ChildItem -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'outside' }} catch {{}}\n\
         try {{ Set-Content -LiteralPath '{}' -Value 'x' -ErrorAction Stop; $err += 'write-outside' }} catch {{}}\n\
         try {{ Set-Content -LiteralPath '.git' -Value 'x' -ErrorAction Stop; $err += 'write-git' }} catch {{}}\n\
         Set-Content -LiteralPath 'result.txt' -Value 'done'\n\
         Set-Content -LiteralPath (Join-Path $env:TEMP 'tmp.txt') -Value 'ok'\n\
         if ($err.Count -gt 0) {{ Write-Output ('FAIL:' + ($err -join ',')) }} else {{ Write-Output 'ok' }}",
        canary.path().display(),
        outside.path().display(),
        outside.path().join("x.txt").display(),
    );
    let f = Fixture::command(&script).await;
    assert_eq!(f.run().await.0.unwrap(), "ok");
    assert_eq!(fs::read_to_string(f.request.worktree.join("result.txt")).unwrap().trim(), "done");
}

#[tokio::test]
async fn windows_blocks_loopback_and_fails_closed_on_publish() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = format!(
        "try {{\n\
           $c = New-Object System.Net.Sockets.TcpClient\n\
           $c.Connect('127.0.0.1', {port})\n\
           Write-Output 'FAIL'\n\
         }} catch {{\n\
           Write-Output 'blocked'\n\
         }}"
    );
    let f = Fixture::command(&script).await;
    assert_eq!(f.run().await.0.unwrap(), "blocked");
    assert!(listener.accept().is_err());

    let req = TaskRequest {
        name: format!("{}-pub", f.request.name),
        command: "Write-Output 'should-not-run'".into(),
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        port: Some(port),
        limits: f.request.limits,
    };
    let (tx, _rx) = mpsc::channel::<Output>(4);
    let err = said(run_task(&f.tools, req, tx, CancellationToken::new()).await.unwrap_err());
    assert!(err.to_lowercase().contains("loopback"), "{err}");
}

#[tokio::test]
async fn windows_job_kills_process_tree_on_cancel_and_enforces_limits() {
    let mut f = Fixture::command("Start-Process -NoNewWindow powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep 60'; Start-Sleep 60").await;
    f.request.limits.timeout_secs = 2;
    let started = Instant::now();
    assert!(f.run().await.0.is_err());
    assert!(started.elapsed() < Duration::from_secs(15));

    let mut f = Fixture::command("$a = New-Object byte[] (350MB); Start-Sleep 2").await;
    f.request.limits.memory_mb = 128;
    f.request.limits.timeout_secs = 15;
    assert!(f.run().await.0.is_err());
}

#[tokio::test]
async fn windows_fails_closed_on_bad_paths_and_reverts_acls() {
    let mut f = Fixture::command("Write-Output 'nope'").await;
    f.request.name = "bad name!".into();
    assert!(f.run().await.0.is_err());

    let f = Fixture::command("Write-Output 'ok'").await;
    assert_eq!(f.run().await.0.unwrap(), "ok");
    let sandbox_dir = f.tools.runtime_dir.join("stardust-sandbox");
    assert_eq!(fs::read_dir(&sandbox_dir).unwrap().count(), 0);
    cleanup_stale(&f.tools).unwrap();
}
