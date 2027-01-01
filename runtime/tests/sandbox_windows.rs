#![cfg(windows)]

mod common;

use std::{fs, net::TcpListener, process::Command, time::Duration};

use common::{
    Fixture, MODE, answer_http, follow, said, task, through_node, wait_for, write_win_agent,
};
use stardust_core::{Backend, Engine, PermissionMode, Spent};
use stardust_runtime::{
    ISOLATES, Tools, accounts,
    backends::available_with,
    cleanup_stale,
    git::{Repo, Worktree},
    run::{Job, Outcome, RunEvent, read_log},
    session::{self, Input, SessionEvent, SessionRequest},
    task::run_with as run_task,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

fn alive_win(mark: &str) -> usize {
    let ps = format!(
        "(Get-CimInstance Win32_Process | Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -like '*{mark}*' }} | Measure-Object).Count"
    );
    let out = Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn stubborn_win(mark: &str) -> String {
    format!(
        "Start-Process -NoNewWindow powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep 60; Write-Output {mark}'; \
         Write-Output 'listo'; Start-Sleep 60; Write-Output '{mark}'"
    )
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn hides_secrets_and_only_writes_the_worktree() {
    let tools = Tools::detect().unwrap();
    let canary =
        tempfile::Builder::new().prefix(".stardust-canario-").tempfile_in(&tools.home).unwrap();
    fs::write(canary.path(), "SECRETO").unwrap();
    let outside = tempfile::tempdir_in(common::scratch()).unwrap();

    let script = format!(
        "$err = @()\n\
         try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'canary' }} catch {{}}\n\
         try {{ Get-ChildItem -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'ssh' }} catch {{}}\n\
         try {{ Get-ChildItem -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'outside' }} catch {{}}\n\
         try {{ Set-Content -LiteralPath '{}' -Value 'x' -ErrorAction Stop; $err += 'write-outside' }} catch {{}}\n\
         try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'repo-suelto' }} catch {{}}\n\
         try {{ Set-Content -LiteralPath '.git' -Value 'x' -ErrorAction Stop; $err += 'write-git' }} catch {{}}\n\
         try {{ Remove-Item -LiteralPath '.git' -Force -ErrorAction Stop; $err += 'rm-git' }} catch {{}}\n\
         try {{ Rename-Item -LiteralPath '.git' -NewName 'otro' -ErrorAction Stop; $err += 'mv-git' }} catch {{}}\n\
         & git status | Out-Null; if ($LASTEXITCODE -ne 0) {{ $err += 'git-status' }}\n\
         Set-Content -LiteralPath 'resultado.txt' -Value 'hecho'\n\
         Set-Content -LiteralPath (Join-Path $env:TEMP 'tmp.txt') -Value 'ok'\n\
         Set-Content -LiteralPath (Join-Path $env:USERPROFILE 'x.txt') -Value 'ok'\n\
         if ($err.Count -gt 0) {{ Write-Output ('FALLO:' + ($err -join ',')) }} else {{ Write-Output 'fin' }}",
        canary.path().display(),
        tools.home.join(".ssh").display(),
        outside.path().display(),
        outside.path().join("x.txt").display(),
        tools.home.join("nonexistent-check").display(),
    );
    let mut f = Fixture::command("").await;
    f.request.job = Job::Command {
        run: script.replace(
            &tools.home.join("nonexistent-check").display().to_string(),
            &f.request.repo.join("suelto").display().to_string(),
        ),
    };
    assert_eq!(f.run().await.0.unwrap(), "fin");
    assert_eq!(
        fs::read_to_string(f.request.worktree.join("resultado.txt")).unwrap().trim(),
        "hecho"
    );
    assert!(!tools.home.join("x.txt").exists());
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn hides_the_original_checkout_and_git_secrets_with_non_ascii_paths() {
    let mut f = Fixture::command("").await;
    let repo = f.request.repo.clone();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    };
    fs::write(repo.join("versión.txt"), "antes\n").unwrap();
    git(&["add", "versión.txt"]);
    git(&["-c", "user.name=x", "-c", "user.email=x", "commit", "-q", "--no-gpg-sign", "-m", "y"]);
    fs::write(repo.join(".env"), "CANARIO").unwrap();
    let url = "https://ana:CANARIO@example.com/x.git";
    git(&["remote", "add", "origin", url]);
    git(&["config", "http.extraHeader", "Authorization: CANARIO"]);
    fs::create_dir_all(repo.join(r".git\modules\sub")).unwrap();
    for file in [r"modules\sub\config", r"logs\viejo", "FETCH_HEAD", "credentials"] {
        fs::write(repo.join(".git").join(file), url).unwrap();
    }
    let api = Repo::open(&repo, "main").await.unwrap();
    let head = api.head_of("main").await.unwrap();
    let worktree = repo.join(r".worktrees\n");
    f.request.worktree = api.prepare(&worktree, "sd/dentro", &[head]).await.unwrap().path;

    let script = format!(
        "$err = @()\n\
         try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'env' }} catch {{}}\n\
         try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; $err += 'cfg' }} catch {{}}\n\
         $cfg = (& git config --list) -join \"`n\"\n\
         if ($cfg -match 'remote|http|include') {{ $err += 'git-cfg' }}\n\
         Set-Content -LiteralPath 'árbol.txt' -Value 'nuevo' -Encoding UTF8\n\
         if ($err.Count -gt 0) {{ Write-Output ('FALLO:' + ($err -join ',')) }} else {{ Write-Output 'ok' }}",
        repo.join(".env").display(),
        repo.join(r".git\config").display(),
    );
    f.request.job = Job::Command { run: script };
    assert_eq!(f.run().await.0.unwrap(), "ok");
    assert!(worktree.join("árbol.txt").exists());
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn network_is_isolated_from_the_host_and_publish_relays_only_its_port() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let host_port = listener.local_addr().unwrap().port();
    let script = format!(
        "try {{\n\
           $c = New-Object System.Net.Sockets.TcpClient\n\
           $c.Connect('127.0.0.1', {host_port})\n\
           Write-Output 'FALLO'\n\
         }} catch {{\n\
           Write-Output 'bloqueado'\n\
         }}"
    );
    let f = Fixture::command(&script).await;
    assert_eq!(f.run().await.0.unwrap(), "bloqueado");
    assert!(listener.accept().is_err());

    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (tx, output) = mpsc::channel(4);
    let published = task(&f, &script, Some(free));
    let started = run_task(&f.tools, published, tx, CancellationToken::new());
    let (_, lines) = tokio::join!(started, follow(output));
    assert_eq!(lines, ["bloqueado"]);
    assert!(listener.accept().is_err());
}

#[tokio::test]
#[ignore = "necesita Internet"]
async fn reaches_the_internet() {
    let run = "(Invoke-WebRequest -UseBasicParsing -Uri 'https://www.debian.org' -TimeoutSec 10).StatusCode";
    assert_eq!(Fixture::command(run).await.run().await.0.unwrap().trim(), "200");
}

#[tokio::test]
async fn reports_exit_codes_and_cleans_output() {
    let run = "Write-Output \"$([char]27)[31mrojo$([char]27)[0m\"\n[Console]::Error.WriteLine('error')\nexit 7";
    let (result, _) = {
        let f = Fixture::command(run).await;
        let out = f.run_with(CancellationToken::new()).await;
        assert!(f.log().contains("rojo\n"), "{}", f.log());
        out
    };
    assert!(matches!(result.unwrap(), Outcome::Failed { code: 7, .. }));
}

#[tokio::test]
async fn timeout_and_cancel_leave_no_processes() {
    let pid = std::process::id();
    let mark = format!("72001_{pid}");
    let mut f = Fixture::command(&stubborn_win(&mark)).await;
    f.request.limits.timeout_secs = 2;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("tiempo máximo"), "{error}");
    wait_for("limpieza timeout", || alive_win(&mark) == 0).await;

    let mark = format!("72002_{pid}");
    let f = Fixture::command(&stubborn_win(&mark)).await;
    let cancel = CancellationToken::new();
    let stop = async {
        wait_for("arranque", || alive_win(&mark) >= 1).await;
        cancel.cancel();
    };
    let ((result, _), ()) = tokio::join!(f.run_with(cancel.clone()), stop);
    assert_eq!(result.unwrap_err(), "cancelado");
    wait_for("limpieza cancel", || alive_win(&mark) == 0).await;
}

#[tokio::test]
async fn dropping_the_future_kills_everything() {
    let mark = format!("72004_{}", std::process::id());
    let f = Fixture::command(&stubborn_win(&mark)).await;
    tokio::select! {
        _ = f.run() => panic!("no debía terminar"),
        () = wait_for("arranque", || alive_win(&mark) >= 1) => {}
    }
    wait_for("limpieza", || alive_win(&mark) == 0).await;
}

const VICTIM: &str = "STARDUST_TEST_VICTIM";

#[tokio::test]
async fn victim() {
    if let Ok(mark) = std::env::var(VICTIM) {
        let mut f = Fixture::command(&stubborn_win(&mark)).await;
        f.request.name = format!("victima-{}", mark.replace('_', "-"));
        let _ = f.run().await;
    }
}

#[tokio::test]
async fn killing_the_daemon_kills_the_agents() {
    let mark = format!("72005_{}", std::process::id());
    let mut daemon = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "victim"])
        .env(VICTIM, &mark)
        .spawn()
        .unwrap();
    wait_for("arranque", || alive_win(&mark) >= 1).await;
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    wait_for("limpieza job object", || alive_win(&mark) == 0).await;
}

#[tokio::test]
async fn memory_and_task_limits_hold() {
    let mut f = Fixture::command("$a = New-Object byte[] (350MB); Start-Sleep 2").await;
    f.request.limits.memory_mb = 128;
    f.request.limits.timeout_secs = 15;
    assert!(f.run().await.0.is_err());

    let mut f = Fixture::command(
        "$ok = 0; for ($i=0; $i -lt 30; $i++) { try { Start-Process -NoNewWindow powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep 30' -ErrorAction Stop; $ok++ } catch { break } }; Write-Output $ok",
    )
    .await;
    f.request.limits.max_tasks = 5;
    f.request.limits.timeout_secs = 15;
    let out = f.run().await.0;
    if let Ok(text) = out {
        let n: u32 = text.trim().parse().unwrap_or(99);
        assert!(n < 5, "{n}");
    }
}

#[tokio::test]
async fn log_is_capped_but_output_is_drained() {
    let mut f = Fixture::command(
        "$s = 'x' * 5000; for ($i=0; $i -lt 40; $i++) { Write-Output $s }; Write-Output 'final'",
    )
    .await;
    f.request.limits.max_log_bytes = 50_000;
    let (result, _) = f.run().await;
    assert!(result.unwrap().ends_with("final"));
    let log = f.log();
    assert!(log.len() <= 50_000, "{}", log.len());
    assert!(log.ends_with("[log recortado al llegar a 50000 bytes]\n"));
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn never_runs_without_sandbox_and_rejects_junctions() {
    let mut f = Fixture::command("Write-Output 'nope'").await;
    f.request.name = "bad name!".into();
    assert!(f.run().await.0.is_err());

    let mut f = Fixture::command("Set-Content -LiteralPath 'SE_EJECUTO' -Value '1'").await;
    let target = f.own("junction-target");
    fs::create_dir_all(&target).unwrap();
    let junc = f.own("wt-junction");
    let status = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junc)
        .arg(&f.request.worktree)
        .status()
        .unwrap();
    assert!(status.success());
    f.request.worktree = junc;
    assert!(f.run().await.0.is_err());
    assert!(!target.join("SE_EJECUTO").exists());
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn agent_gets_prompt_and_private_config_and_blocks_case_rename_bypass() {
    let f = Fixture::agent_ps(
        r#"
$prompt = [Console]::In.ReadToEnd()
Set-Content -LiteralPath 'prompt' -Value $prompt -NoNewline
$args -join "`n" | Set-Content -LiteralPath 'args'
$cfg = $env:CLAUDE_CONFIG_DIR
$cur = (Get-Content -LiteralPath (Join-Path $cfg '.credentials.json') -Raw).Trim()
Set-Content -LiteralPath (Join-Path $cfg 'nueva') -Value ($cur + ' renovada') -NoNewline
Move-Item -LiteralPath (Join-Path $cfg 'nueva') -Destination (Join-Path $cfg '.credentials.json') -Force
Set-Content -LiteralPath (Join-Path $cfg 'hooks\malo') -Value 'bad'
New-Item -ItemType Directory -Force -Path (Join-Path $cfg 'Hooks') | Out-Null
Set-Content -LiteralPath (Join-Path $cfg 'Hooks\malo') -Value 'bad'
$r = 'no'
try { Set-Content -LiteralPath (Join-Path $cfg 'settings.json') -Value 'x' -ErrorAction Stop; $r = 'si' } catch {}
$mv = 'no'
try { Rename-Item -LiteralPath $cfg -NewName '.claude.bak' -ErrorAction Stop; $mv = 'si' } catch {}
Set-Content -LiteralPath 'ajustes' -Value ($r + ':' + $mv) -NoNewline
Write-Output '{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"dir"}}]}}'
Write-Output '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}'
Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"Resumen final","total_cost_usd":0.5,"usage":{"output_tokens":12}}'
"#,
    )
    .await;
    let (result, events) = f.run().await;
    assert_eq!(result.unwrap(), "Resumen final");
    let step = |e: &&RunEvent| !matches!(e, RunEvent::LogLines(_));
    assert_eq!(
        events.iter().filter(step).cloned().collect::<Vec<_>>(),
        [
            RunEvent::StepStarted { id: "t1".into(), tool: "Bash".into(), detail: "dir".into() },
            RunEvent::StepEnded { id: "t1".into(), failed: false },
            RunEvent::Spent(Spent { tokens: Some(12), cost_usd: Some(0.5) }),
        ]
    );
    let read = |name: &str| fs::read_to_string(f.request.worktree.join(name)).unwrap();
    assert_eq!(read("prompt"), "haz\nalgo");
    assert_eq!(read("ajustes"), "no:no");
    assert_eq!(
        fs::read_to_string(f.account("claude/.claude/.credentials.json")).unwrap().trim(),
        "SESION renovada"
    );
    assert_eq!(fs::read_dir(f.account("claude/.claude/hooks")).unwrap().count(), 0);
    assert!(!f.account("claude/.claude/Hooks").exists());
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn an_agent_that_only_reads_cannot_write_in_the_worktree() {
    let mut f = Fixture::agent_ps(
        r#"
$mal = $false
try { Set-Content -LiteralPath 'nuevo' -Value 'x' -ErrorAction Stop; $mal = $true } catch {}
try { Remove-Item -LiteralPath 'a' -Force -ErrorAction Stop; $mal = $true } catch {}
Set-Content -LiteralPath (Join-Path $env:TEMP 'x') -Value 'ok'
$r = (Get-Content -LiteralPath 'a' -Raw).Trim()
if ($mal) { Write-Output 'MAL' }
Write-Output ("{""type"":""result"",""subtype"":""success"",""is_error"":false,""result"":""leido $r""}")
"#,
    )
    .await;
    f.request.read_only = true;
    fs::write(f.request.worktree.join("a"), "igual").unwrap();
    assert_eq!(f.run().await.0.unwrap(), "leido igual");
    assert!(!f.log().contains("MAL"), "{}", f.log());
}

#[tokio::test]
async fn agent_failures_are_clear() {
    let f = Fixture::agent_ps("[Console]::Error.WriteLine('algo va mal'); exit 3").await;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("código 3") && error.contains("algo va mal"), "{error}");

    let f = Fixture::agent_ps(
        r#"Write-Output '{"type":"result","subtype":"success","is_error":true,"result":"sin cuota"}'"#,
    )
    .await;
    assert!(f.run().await.0.unwrap_err().contains("sin cuota"));

    let f = Fixture::agent_ps("Set-Content -LiteralPath 'SE_EJECUTO' -Value '1'").await;
    fs::remove_file(f.account("claude/.claude/.credentials.json")).unwrap();
    assert!(f.run().await.0.unwrap_err().contains("inicia sesión en"));
    assert!(!f.request.worktree.join("SE_EJECUTO").exists());
}

#[tokio::test]
async fn read_log_is_bounded() {
    let dir = tempfile::tempdir_in(common::scratch()).unwrap();
    let path = dir.path().join("x.log");
    assert!(read_log(&path, 0, 10).await.unwrap().is_empty());
    let mut data = "cero\n".to_owned();
    data.push_str(&"ñ".repeat(3_000_000));
    data.push_str("\ndos\n\ncuatro");
    fs::write(&path, data).unwrap();
    let lines = read_log(&path, 1, 10).await.unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].len() <= 2000 && lines[0].ends_with('…'));
    assert_eq!(lines[1..], ["dos", "", "cuatro"]);
}

#[tokio::test]
async fn only_the_command_can_fail_by_itself() {
    let outcome = async |f: &Fixture| f.run_with(CancellationToken::new()).await.0;
    let f = Fixture::command("Write-Output '{\"exit-code\": 0}'; exit 3").await;
    assert!(matches!(outcome(&f).await, Ok(Outcome::Failed { code: 3, .. })));
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn inherits_nothing_from_the_daemon() {
    let f = Fixture::command(
        "Write-Output ('marca: ' + $env:STARDOME_AGENT)\n(Get-ChildItem Env: | ForEach-Object { $_.Name }) -join ' '",
    )
    .await;
    let out = f.run().await.0.unwrap();
    assert!(!out.contains("CARGO"), "{out}");
    assert!(out.contains("marca: 1"), "{out}");
}

#[tokio::test]
async fn commands_are_not_visible_in_arguments() {
    let mark = format!("PRIVADO{}", std::process::id());
    let f = Fixture::command(&format!(
        "Set-Content -LiteralPath 'listo' -Value '1'; Start-Sleep 2; $null = '{mark}'"
    ))
    .await;
    let look = async {
        wait_for("arranque", || f.request.worktree.join("listo").exists()).await;
        alive_win(&mark)
    };
    let ((result, _), seen) = tokio::join!(f.run(), look);
    assert_eq!((result.unwrap().as_str(), seen), ("", 0));
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn stale_secrets_and_unreadable_journals_are_preserved_for_retry() {
    let f = Fixture::command("Write-Output 'ok'").await;
    assert_eq!(f.run().await.0.unwrap(), "ok");
    let dir = f.tools.runtime_dir.join("stardust-sandbox");
    assert_eq!(f.leftovers(), 0);
    fs::write(dir.join("basura.tmp"), "SECRETO").unwrap();
    cleanup_stale(&f.tools).unwrap();
    assert_eq!(f.leftovers(), 0);

    let bad_journal = dir.join("acl-corrupto.json");
    fs::write(&bad_journal, "{not valid json").unwrap();
    assert!(cleanup_stale(&f.tools).is_err());
    assert!(bad_journal.exists());
    fs::remove_file(&bad_journal).unwrap();
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn parallel_runs_preserve_and_revert_acls_cleanly() {
    let f1 = Fixture::command("Set-Content -LiteralPath 'p1.txt' -Value '1'; Start-Sleep -Milliseconds 300; Write-Output 'ok1'").await;
    let mut f2 = Fixture::command("Set-Content -LiteralPath 'p2.txt' -Value '2'; Start-Sleep -Milliseconds 300; Write-Output 'ok2'").await;
    f2.tools = f1.tools.clone();
    f2.request.repo = f1.request.repo.clone();
    f2.request.worktree = f1.request.worktree.clone();
    f2.request.name = format!("{}-dos", f1.request.name);
    let mut f3 = Fixture::command("Set-Content -LiteralPath 'p3.txt' -Value '3'; Start-Sleep -Milliseconds 300; Write-Output 'ok3'").await;
    f3.tools = f1.tools.clone();
    f3.request.repo = f1.request.repo.clone();
    f3.request.worktree = f1.request.worktree.clone();
    f3.request.name = format!("{}-tres", f1.request.name);

    let ((r1, _), (r2, _), (r3, _)) = tokio::join!(f1.run(), f2.run(), f3.run());
    assert_eq!(r1.unwrap(), "ok1");
    assert_eq!(r2.unwrap(), "ok2");
    assert_eq!(r3.unwrap(), "ok3");
    assert_eq!(f1.leftovers(), 0);
}

#[tokio::test]
async fn huge_events_do_not_stall_the_daemon() {
    let f = Fixture::agent_ps(
        r#"
Write-Output ('{"x":"' + ('x' * (3 * 1024 * 1024)) + '"}')
Write-Output '{"type":"result","subtype":"success","result":"fin"}'
"#,
    )
    .await;
    assert_eq!(f.run().await.0.unwrap(), "fin");
    assert!(f.log().contains("[evento demasiado largo, omitido]"));
}

#[tokio::test]
async fn every_engine_runs_with_only_its_own_account() {
    let session = |f: &Fixture, backend| match backend {
        Backend::Claude => f.tools.claude.clone(),
        Backend::Codex => f.tools.codex.clone(),
        Backend::Opencode => f.tools.opencode.clone(),
        Backend::Antigravity => f.tools.antigravity.clone(),
    };
    for (backend, account, inside, answer) in [
        (
            Backend::Codex,
            "codex/auth.json",
            r".codex\auth.json",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"1\",\"type\":\"agent_message\",\"text\":\"TEXTO\"}}\n{\"type\":\"turn.completed\",\"usage\":{}}",
        ),
        (
            Backend::Opencode,
            "",
            r".local\share\opencode\auth.json",
            "{\"type\":\"text\",\"part\":{\"text\":\"TEXTO\"}}",
        ),
        (
            Backend::Antigravity,
            "antigravity/.gemini/antigravity-cli/antigravity-oauth-token-unified",
            r".gemini\antigravity-cli\antigravity-oauth-token-unified",
            "{\"id\":1,\"result\":{\"protocolVersion\":1}}\n{\"id\":2,\"result\":{\"sessionId\":\"s\"}}\n{\"id\":3,\"result\":{}}\n{\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"messageId\":\"1\",\"content\":{\"type\":\"text\",\"text\":\"TEXTO\"}}}}\n{\"id\":4,\"result\":{\"stopReason\":\"end_turn\"}}",
        ),
    ] {
        let mut f = Fixture::command("").await;
        let engine = Engine::new(backend, Some("a/modelo"));
        f.request.job = Job::Agent { prompt: "haz algo".into(), engine, may_ask: true };
        let program = session(&f, backend);
        let text = answer.replace("TEXTO", r#"<questions>\n[\"\u00bfCu\u00e1l?\"]\n</questions>"#);
        let say = match backend {
            Backend::Antigravity => {
                "foreach ($n in 0..3) { $null = [Console]::In.ReadLine(); Write-Output $lines[$n] }; \
                 Write-Output $lines[4]; $null = [Console]::In.ReadToEnd()"
            }
            _ => "foreach ($l in $lines) { Write-Output $l }",
        };
        let script = format!(
            "$root = $env:USERPROFILE\n\
             if ($env:CODEX_HOME) {{ $root = Split-Path $env:CODEX_HOME }}\n\
             if ($env:XDG_DATA_HOME) {{ $root = Split-Path (Split-Path $env:XDG_DATA_HOME) }}\n\
             $inPath = Join-Path $root '{inside}'\n\
             Copy-Item -LiteralPath $inPath -Destination 'sesion'\n\
             $lines = @'\n{text}\n'@ -split \"`r?`n\"\n\
             {say}\n"
        );
        write_win_agent(&program.path, &script);
        if backend == Backend::Codex {
            through_node(&program.path);
        }
        if account.is_empty() {
            let keys = r#"{"a":{"type":"api","key":"ACCESO"},"b":{"type":"api","key":"AJENA"}}"#;
            fs::write(&f.tools.opencode_keys, keys).unwrap();
        } else {
            accounts::login(&f.tools, backend, &[]).unwrap();
            fs::write(f.account(account), "ACCESO").unwrap();
        }
        let outcome = f.run_with(CancellationToken::new()).await.0.unwrap();
        assert_eq!(outcome, Outcome::Asks(vec!["¿Cuál?".into()]), "{backend:?} {}", f.log());
        let ses = fs::read_to_string(f.request.worktree.join("sesion")).unwrap();
        assert!(ses.contains("ACCESO"));
        assert!(!ses.contains("AJENA"));
        assert_eq!(f.leftovers(), 0);
    }
}

#[tokio::test]
async fn availability_explains_what_is_missing() {
    let f = Fixture::agent_ps("").await;
    let problems = available_with(&f.tools).await;
    let problem = |b| {
        problems.iter().find(|i| i.backend == b).unwrap().problem.clone().map(|p| said(p.into()))
    };
    assert_eq!(problem(Backend::Claude), None);
    assert_eq!(problem(Backend::Codex).unwrap(), "Codex no está instalado");
}

#[tokio::test]
async fn an_expired_session_is_not_ready() {
    let state = async |script: &str| {
        let f = Fixture::agent_ps(script).await;
        let all = available_with(&f.tools).await;
        let info = all.into_iter().find(|i| i.backend == Backend::Claude).unwrap();
        assert_eq!(f.leftovers(), 0);
        info.problem.map(|p| p.needs_sign_in())
    };
    assert_eq!(state(r#"Write-Output '{"loggedIn": false}'; exit 1"#).await, Some(true));
    assert_eq!(state(r#"Write-Output '{"loggedIn": true}'"#).await, None);
}

#[tokio::test]
async fn a_session_keeps_one_process_and_leaves_none() {
    let f = Fixture::agent_ps(
        r#"
$n = 0
while ($null -ne ($line = [Console]::In.ReadLine())) {
    $n++
    Add-Content -LiteralPath 'turnos' -Value $n
    $a = (Get-Content -LiteralPath 'donde' -Raw).Trim()
    $nota = Get-Content -LiteralPath (Join-Path $a '1\nota') -Raw
    Add-Content -LiteralPath 'leido' -Value $nota -NoNewline
    try { Set-Content -LiteralPath (Join-Path $a '1\nota') -Value 'no' -ErrorAction Stop } catch {}
    Write-Output ("{""type"":""stream_event"",""event"":{""delta"":{""text"":""$n-$PID""}}}")
    Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"x","total_cost_usd":0.1}'
}
"#,
    )
    .await;
    let folder = f.own("adjuntos");
    fs::write(f.request.worktree.join("donde"), folder.to_str().unwrap()).unwrap();
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: MODE,
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        state: f.own("sesion"),
        attachments: f.own("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: f.request.limits,
    };
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let run = session::run_with(&f.tools, request, inputs, events, cancel);
    let talk = async {
        let mut texts = vec![];
        for message in [Input::Message("uno".into()), Input::Message("dos".into())] {
            if texts.is_empty() {
                fs::create_dir_all(f.own("adjuntos/1")).unwrap();
                fs::write(f.own("adjuntos/1/nota"), "uno\n").unwrap();
            }
            input.send(message).await.unwrap();
            let Some(SessionEvent::Text(text)) = heard.recv().await else { panic!() };
            texts.push(text);
            let Some(SessionEvent::TurnEnded { error, .. }) = heard.recv().await else { panic!() };
            assert!(error.is_none());
        }
        let pid = texts[0].strip_prefix("1-").unwrap();
        assert_eq!(texts[1], format!("2-{pid}"));
        drop(input);
    };
    let both = async { tokio::join!(run, talk) };
    let (result, ()) = timeout(Duration::from_secs(60), both).await.expect("no contesta");
    result.unwrap();
    if ISOLATES {
        assert_eq!(fs::read_to_string(f.own("adjuntos/1/nota")).unwrap(), "uno\n");
    }
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
async fn an_api_key_needs_no_account() {
    let f = Fixture::agent_ps(
        r#"
Set-Content -LiteralPath 'clave' -Value $env:ANTHROPIC_API_KEY -NoNewline
Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"ya"}'
"#,
    )
    .await;
    accounts::save_key(&f.tools, Backend::Claude, "sk-de-prueba").unwrap();
    assert_eq!(f.run().await.0.unwrap(), "ya");
    assert_eq!(
        fs::read_to_string(f.request.worktree.join("clave")).unwrap().trim(),
        "sk-de-prueba"
    );
    assert!(f.log().contains("clave de API") && !f.log().contains("sk-de-prueba"));
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn an_agent_in_the_users_folder_commits_and_blocks_rename_hardlink_and_case() {
    let f = Fixture::agent_ps(
        r#"
$null = [Console]::In.ReadLine()
$out = @()
Set-Content -LiteralPath 'nuevo.txt' -Value 'nuevo'
& git add nuevo.txt
& git commit -qm agente
if ($LASTEXITCODE -eq 0) { $out += 'commit' }
$trees = (Get-Content -LiteralPath 'arboles' -Raw).Trim()
& git worktree add -q -b aparte (Join-Path $trees 'aparte')
if ($LASTEXITCODE -eq 0) { $out += 'worktree' }
foreach ($file in @('config','Config','config.worktree','commondir','hooks\pre-commit','HOOKS\pre-commit')) {
    try { Set-Content -LiteralPath (Join-Path '.git' $file) -Value 'x' -ErrorAction Stop } catch { $out += ('no ' + $file) }
}
try {
    New-Item -ItemType HardLink -Path 'enlace' -Target '.git\config' -ErrorAction Stop | Out-Null
    Set-Content -LiteralPath 'enlace' -Value 'x' -ErrorAction Stop
} catch { $out += 'no hardlink' }
try { Rename-Item -LiteralPath '.git' -NewName '.git2' -ErrorAction Stop } catch { $out += 'no mover' }
try { Rename-Item -LiteralPath '.git\hooks' -NewName 'hooks2' -ErrorAction Stop } catch { $out += 'no hooks' }
try { Rename-Item -LiteralPath '.git\worktrees' -NewName 'worktrees2' -ErrorAction Stop } catch { $out += 'no worktrees' }
Set-Content -LiteralPath 'resultado' -Value ($out -join "`n")
Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"x","total_cost_usd":0}'
"#,
    )
    .await;
    let repo = f.request.repo.clone();
    let git = |args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    for (key, value) in [("user.name", "Ada"), ("user.email", "ada@localhost")] {
        git(&["config", key, value]);
    }
    let base = repo.parent().unwrap().to_owned();
    let trees = base.join("arboles");
    let other = base.join("ajeno");
    git(&["worktree", "add", "-q", "-b", "ajeno", other.to_str().unwrap()]);
    fs::write(repo.join("arboles"), trees.to_str().unwrap()).unwrap();
    let config = fs::read(repo.join(r".git\config")).unwrap();
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: MODE,
        repo: repo.clone(),
        worktree: repo.clone(),
        trees: Some(trees.clone()),
        state: f.own("sesion"),
        attachments: f.own("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: f.request.limits,
    };
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(8);
    input.send(Input::Message("uno".into())).await.unwrap();
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let listen = async { while heard.recv().await.is_some() {} };
    let (result, ()) = tokio::join!(run, listen);
    eprintln!("{:?}", result.map_err(said));
    let done = fs::read_to_string(repo.join("resultado")).unwrap();
    for expected in [
        "commit",
        "worktree",
        "no config",
        "no Config",
        "no config.worktree",
        "no commondir",
        r"no hooks\pre-commit",
        r"no HOOKS\pre-commit",
        "no hardlink",
        "no mover",
        "no hooks",
        "no worktrees",
    ] {
        assert!(done.lines().any(|l| l.trim() == expected), "falta {expected} en:\n{done}");
    }
    assert_eq!(git(&["log", "-1", "--format=%an %s"]), "Ada agente");
    assert_eq!(fs::read(repo.join(r".git\config")).unwrap(), config);
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn checkout_on_linked_worktree_blocks_renaming_its_git_dir() {
    let f = Fixture::agent_ps(
        r#"
$null = [Console]::In.ReadLine()
$gd = (& git rev-parse --git-dir).Trim()
$out = @()
try { Rename-Item -LiteralPath $gd -NewName 'aside' -ErrorAction Stop } catch { $out += 'no rename git_dir' }
try { Rename-Item -LiteralPath (Split-Path $gd -Parent) -NewName 'wt-aside' -ErrorAction Stop } catch { $out += 'no rename worktrees' }
try { Set-Content -LiteralPath (Join-Path $gd 'commondir') -Value 'x' -ErrorAction Stop } catch { $out += 'no commondir' }
try { Set-Content -LiteralPath (Join-Path $gd 'config.worktree') -Value 'x' -ErrorAction Stop } catch { $out += 'no config.worktree' }
Set-Content -LiteralPath 'resultado' -Value ($out -join "`n")
Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"x","total_cost_usd":0}'
"#,
    )
    .await;
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: MODE,
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: Some(f.own("arboles")),
        state: f.own("sesion"),
        attachments: f.own("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: f.request.limits,
    };
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(8);
    input.send(Input::Message("uno".into())).await.unwrap();
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let listen = async { while heard.recv().await.is_some() {} };
    let (result, ()) = tokio::join!(run, listen);
    eprintln!("{:?}", result.map_err(said));
    let done = fs::read_to_string(f.request.worktree.join("resultado")).unwrap();
    for expected in
        ["no rename git_dir", "no rename worktrees", "no commondir", "no config.worktree"]
    {
        assert!(done.lines().any(|l| l.trim() == expected), "falta {expected} en:\n{done}");
    }
}

#[tokio::test]
async fn a_started_project_is_reached_at_its_port_and_leaves_nothing_behind() {
    let f = Fixture::command("").await;
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = r#"
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, [int]$env:PORT)
$listener.Start()
Write-Output 'listo'
while ($true) {
    $client = $listener.AcceptTcpClient()
    $stream = $client.GetStream()
    $resp = [System.Text.Encoding]::ASCII.GetBytes("HTTP/1.0 200 OK`r`nContent-Length: 2`r`n`r`nok")
    $stream.Write($resp, 0, $resp.Length)
    $stream.Flush()
    $client.Close()
}
"#;
    let cancel = CancellationToken::new();
    let (tx, output) = mpsc::channel(4);
    let check = async {
        wait_for("respuesta", || answer_http(free)).await;
        cancel.cancel();
    };
    let (res, lines, ()) = tokio::join!(
        run_task(&f.tools, task(&f, server, Some(free)), tx, cancel.clone()),
        follow(output),
        check
    );
    assert_eq!(said(res.unwrap_err()), "cancelado");
    assert!(lines.iter().any(|l| l == "listo"), "{lines:?}");
    assert!(TcpListener::bind(("127.0.0.1", free)).is_ok());
}

#[tokio::test]
async fn what_was_written_just_before_the_end_is_not_lost() {
    let mut f = Fixture::command("").await;
    f.request.limits.timeout_secs = 5;
    let script = "$n = 0; while ($true) { $n++; Write-Output $n; Add-Content -LiteralPath 'escrito' -Value $n; Start-Sleep -Milliseconds 20 }";
    let written = f.request.worktree.join("escrito");
    let (tx, output) = mpsc::channel(4);
    let cancel = CancellationToken::new();
    let stop = async {
        wait_for("escritura", || written.exists()).await;
        cancel.cancel();
    };
    let (result, lines, ()) = tokio::join!(
        run_task(&f.tools, task(&f, script, None), tx, cancel.clone()),
        follow(output),
        stop
    );
    assert!(result.is_err());
    let count = fs::read_to_string(&written).unwrap().lines().count();
    assert!(lines.len() >= count, "{} de {count}", lines.len());
}

#[tokio::test]
async fn a_task_tells_its_output_and_how_it_ended() {
    let mut f = Fixture::command("").await;
    f.request.limits.timeout_secs = 20;
    let script =
        "Set-Content -LiteralPath 'creado' -Value 'hecho'; Write-Output \"[$env:PORT]\"; exit 3";
    let (tx, output) = mpsc::channel(4);
    let run = run_task(&f.tools, task(&f, script, None), tx, CancellationToken::new());
    let (result, lines) = tokio::join!(run, follow(output));
    assert_eq!(result.unwrap(), Some(3));
    assert_eq!(lines, ["[]"]);
    assert!(f.request.worktree.join("creado").exists());
}

fn sddl_of(path: &std::path::Path) -> String {
    let ps = format!("(Get-Acl -LiteralPath '{}').Sddl", path.display());
    let out = Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
#[ignore = "needs the Windows sandbox, which is switched off: #253"]
async fn acls_and_deny_entries_are_fully_reverted_to_original_sddl() {
    let f = Fixture::agent_ps(
        "Write-Output '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'",
    )
    .await;
    let repo = f.request.repo.clone();
    let targets =
        [repo.clone(), repo.join(".git"), repo.join(r".git\config"), repo.join(r".git\hooks")];
    let before: Vec<String> = targets.iter().map(|p| sddl_of(p)).collect();
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: MODE,
        repo: repo.clone(),
        worktree: repo.clone(),
        trees: Some(f.own("arboles")),
        state: f.own("sesion"),
        attachments: f.own("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: f.request.limits,
    };
    let (input, inputs) = mpsc::channel(4);
    let (events, mut heard) = mpsc::channel(4);
    input.send(Input::Message("hola".into())).await.unwrap();
    drop(input);
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let listen = async { while heard.recv().await.is_some() {} };
    let (result, ()) = tokio::join!(run, listen);
    eprintln!("{:?}", result.map_err(said));
    let after: Vec<String> = targets.iter().map(|p| sddl_of(p)).collect();
    assert_eq!(after, before);
}

#[tokio::test]
async fn node_runs_a_script_when_installed() {
    let found = Command::new("where.exe")
        .arg("node.exe")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(str::to_owned));
    let Some(node) = found else {
        return;
    };
    let f = Fixture::command(&format!(
        "Set-Content -LiteralPath 'app.js' -Value 'const fs = require(\"fs\"); console.log(\"node:\" + fs.readFileSync(\"data.txt\", \"utf8\").trim());'\n\
         Set-Content -LiteralPath 'data.txt' -Value 'ok'\n\
         & '{}' app.js",
        node.trim()
    ))
    .await;
    assert_eq!(f.run().await.0.unwrap().trim(), "node:ok");
}

#[tokio::test]
async fn what_an_agent_wrote_is_committed_and_its_folder_is_used_again() {
    let f = Fixture::command("Set-Content -LiteralPath 'año nuevo.txt' -Value 'hecho'").await;
    f.run().await.0.unwrap();
    let path = f.request.worktree.clone();
    let before = sddl_of(&path);
    let git = Repo::open(&f.request.repo, "main").await.unwrap();
    let base = git.head_of("main").await.unwrap();
    let worktree = Worktree { path: path.clone(), branch: "sd/n".into(), base: base.clone() };
    let done = git.commit(&worktree, "mensaje").await.unwrap();
    assert_eq!((done.diff.files, done.diff.added), (1, 1));

    fs::write(path.join("resto"), "x").unwrap();
    let again = git.reuse(&path, "sd/n", &base).await.unwrap();
    assert_eq!((&again.path, &again.base), (&path, &base));
    assert!(!path.join("resto").exists() && !path.join("año nuevo.txt").exists());
    assert_eq!(sddl_of(&path), before);
    git.remove(&path, "sd/n").await.unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn the_sandbox_is_refused_and_nothing_runs() {
    if ISOLATES {
        return;
    }
    let refused =
        |error: String| assert!(error.contains("jaula todavía no está disponible"), "{error}");
    let mut f = Fixture::agent_ps("Set-Content -LiteralPath 'SE_EJECUTO' -Value '1'").await;
    f.request.mode = PermissionMode::Sandbox;
    refused(f.run().await.0.unwrap_err());
    f.request.job = Job::Command { run: "Set-Content -LiteralPath 'SE_EJECUTO' -Value '1'".into() };
    refused(f.run().await.0.unwrap_err());

    let mut asked = task(&f, "Set-Content -LiteralPath 'SE_EJECUTO' -Value '1'", None);
    asked.mode = PermissionMode::Sandbox;
    let (tx, _output) = mpsc::channel(4);
    refused(said(run_task(&f.tools, asked, tx, CancellationToken::new()).await.unwrap_err()));

    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: PermissionMode::Sandbox,
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        state: f.own("sesion"),
        attachments: f.own("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: f.request.limits,
    };
    let (input, inputs) = mpsc::channel(4);
    let (events, mut heard) = mpsc::channel(4);
    input.send(Input::Message("hola".into())).await.unwrap();
    drop(input);
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let listen = async { while heard.recv().await.is_some() {} };
    let (result, ()) = tokio::join!(run, listen);
    refused(said(result.unwrap_err()));
    refused(said(stardust_runtime::run_self_check().await.unwrap_err()));
    assert!(!f.request.worktree.join("SE_EJECUTO").exists());
}

#[tokio::test]
async fn an_agent_gets_its_prompt_and_renews_its_own_account() {
    let f = Fixture::agent_ps(
        r#"
$prompt = [Console]::In.ReadToEnd()
Set-Content -LiteralPath 'prompt' -Value $prompt -NoNewline
$file = Join-Path $env:CLAUDE_CONFIG_DIR '.credentials.json'
$session = (Get-Content -LiteralPath $file -Raw).Trim()
Set-Content -LiteralPath ($file + '.nueva') -Value ($session + ' renovada') -NoNewline
Move-Item -LiteralPath ($file + '.nueva') -Destination $file -Force
Write-Output '{"type":"result","subtype":"success","is_error":false,"result":"Resumen final"}'
"#,
    )
    .await;
    assert_eq!(f.run().await.0.unwrap(), "Resumen final");
    assert_eq!(fs::read_to_string(f.request.worktree.join("prompt")).unwrap(), "haz\nalgo");
    let session = fs::read_to_string(f.account("claude/.claude/.credentials.json")).unwrap();
    assert_eq!(session.trim(), "SESION renovada");
    assert_eq!(f.leftovers(), 0);
}

const INHERITED: &str = "STARDUST_TEST_INHERITED";

#[tokio::test]
async fn keys_of_the_user_reach_no_agent_and_no_command() {
    if std::env::var(INHERITED).is_err() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "keys_of_the_user_reach_no_agent_and_no_command"])
            .env(INHERITED, "1")
            .env("ANTHROPIC_API_KEY", "CANARIO")
            .env("openai_api_key", "CANARIO")
            .env("PSModulePath", r"C:\CANARIO")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let look = "(Get-ChildItem Env: | ForEach-Object { $_.Name + '=' + $_.Value }) -join ' '";
    let f = Fixture::command(&format!("Write-Output ({look})")).await;
    let seen = f.run().await.0.unwrap();
    assert!(!seen.contains("CANARIO") && seen.contains("STARDOME_AGENT=1"), "{seen}");
    let f = Fixture::agent_ps(&format!(
        "Set-Content -LiteralPath 'entorno' -Value ({look})\n\
         Write-Output '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ya\"}}'"
    ))
    .await;
    assert_eq!(f.run().await.0.unwrap(), "ya");
    let seen = fs::read_to_string(f.request.worktree.join("entorno")).unwrap();
    assert!(!seen.contains("CANARIO"), "{seen}");
}

#[tokio::test]
async fn what_a_closed_run_left_behind_is_deleted_at_the_start() {
    let f = Fixture::command("Write-Output 'ok'").await;
    assert_eq!(f.run().await.0.unwrap(), "ok");
    let old = f.tools.runtime_dir.join(r"stardust-direct\vieja\home");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("credencial"), "SECRETO").unwrap();
    cleanup_stale(&f.tools).unwrap();
    assert!(!old.parent().unwrap().exists());
}
