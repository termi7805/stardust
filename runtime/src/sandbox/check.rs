use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::Result;
use stardust_system::files;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use super::{ISOLATES, Quota, Sandbox, Stream, Tools, cleanup_stale, paths::SCRIPT_NAME};
use crate::{git::Repo, problem::explain};

#[derive(Clone, Debug)]
pub struct CheckResult {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

const CHECK_QUOTA: Quota = Quota { memory_mb: 1024, max_tasks: 32, timeout_secs: 20 };

fn run_git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(args).current_dir(repo).output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

struct CheckEnv<'a> {
    tools: &'a Tools,
    repo: &'a Path,
    worktree: &'a Path,
}

async fn run_script(
    env: &CheckEnv<'_>,
    name: &str,
    quota: Quota,
    checkout_trees: Option<&Path>,
    network: bool,
    script: &str,
    stdin_bytes: Option<&[u8]>,
) -> Result<(Option<i32>, String, String)> {
    let mut sb = Sandbox::new(env.tools, name, quota)?;
    if network {
        sb.developer()?;
    }
    match checkout_trees {
        Some(trees) => sb.checkout(env.repo, Some(trees)).await?,
        None => sb.worktree(env.repo, env.worktree, true).await?,
    }
    let script_path = sb.stage_file(SCRIPT_NAME, script.as_bytes())?;
    let program = sb.shell_file(&script_path);
    let stdin = if stdin_bytes.is_some() { Stream::Piped } else { Stream::Null };
    let mut running = sb.spawn(&program, stdin, Stream::Piped, Stream::Piped).await?;

    if let Some(bytes) = stdin_bytes
        && let Some(mut child_in) = running.child.stdin.take()
    {
        let _ = child_in.write_all(bytes).await;
        let _ = child_in.shutdown().await;
    }

    let mut stdout_r = running.child.stdout.take();
    let mut stderr_r = running.child.stderr.take();
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let stdout_fut = async {
        if let Some(ref mut r) = stdout_r {
            let _ = r.read_to_end(&mut out_buf).await;
        }
    };
    let stderr_fut = async {
        if let Some(ref mut r) = stderr_r {
            let _ = r.read_to_end(&mut err_buf).await;
        }
    };
    let waited = timeout(Duration::from_secs(quota.timeout_secs.max(5)), async {
        let (code, (), ()) = tokio::join!(running.wait(), stdout_fut, stderr_fut);
        code
    })
    .await;
    let finished = running.finish().await;
    finished?;
    let code = match waited {
        Ok(res) => res?,
        Err(_) => None,
    };
    Ok((
        code,
        String::from_utf8_lossy(&out_buf).into_owned(),
        String::from_utf8_lossy(&err_buf).into_owned(),
    ))
}

fn perm_snapshot(paths: &[PathBuf]) -> Result<Vec<String>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let mode = fs::metadata(p)?.permissions().mode() & 0o7777;
            out.push(format!("{mode:o}"));
        }
        Ok(out)
    }
    #[cfg(windows)]
    {
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let ps = format!("(Get-Acl -LiteralPath '{}').Sddl", p.display());
            let res = Command::new("powershell.exe")
                .env_remove("PSModulePath")
                .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
                .output()?;
            anyhow::ensure!(res.status.success(), "Get-Acl failed for {}", p.display());
            out.push(String::from_utf8_lossy(&res.stdout).trim().to_owned());
        }
        Ok(out)
    }
}

fn alive_marker(mark: &str) -> usize {
    #[cfg(target_os = "linux")]
    {
        fs::read_dir("/proc")
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
            .filter(|cmd| String::from_utf8_lossy(cmd).contains(mark))
            .count()
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("/bin/ps")
            .args(["-axo", "command="])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout).lines().filter(|l| l.contains(mark)).count()
            })
            .unwrap_or(0)
    }
    #[cfg(windows)]
    {
        let ps = format!(
            "(Get-CimInstance Win32_Process | Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -like '*{mark}*' }} | Measure-Object).Count"
        );
        Command::new("powershell.exe")
            .env_remove("PSModulePath")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
            .unwrap_or(usize::MAX)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = mark;
        0
    }
}

fn ok(name: &'static str, detail: impl Into<String>) -> CheckResult {
    CheckResult { name, ok: true, detail: detail.into() }
}

fn fail(name: &'static str, detail: impl Into<String>) -> CheckResult {
    CheckResult { name, ok: false, detail: detail.into() }
}

pub async fn run_self_check() -> Result<Vec<CheckResult>> {
    anyhow::ensure!(ISOLATES, stardust_core::Problem::NoIsolation);
    let mut results = Vec::new();
    let mut tools = Tools::detect()?;
    let temp = tempfile::tempdir()?;
    let base = files::real(temp.path())?;
    tools.runtime_dir = base.join("run");
    fs::create_dir_all(&tools.runtime_dir)?;
    tools.accounts = base.join("cuentas");

    let repo = base.join("repo");
    fs::create_dir_all(&repo)?;
    run_git(&repo, &["init", "-q", "-b", "main"])?;
    run_git(&repo, &["config", "user.name", "SandboxCheck"])?;
    run_git(&repo, &["config", "user.email", "check@localhost"])?;
    run_git(&repo, &["config", "commit.gpgSign", "false"])?;
    fs::write(repo.join("README.md"), "init\n")?;
    run_git(&repo, &["add", "README.md"])?;
    run_git(&repo, &["commit", "-q", "-m", "init"])?;

    let git = Repo::open(&repo, "main").await?;
    let head = git.head_of("main").await?;
    let worktree = git.prepare(&base.join("wt"), "sd/check", &[head]).await?.path;
    let trees = base.join("trees");
    let env = CheckEnv { tools: &tools, repo: &repo, worktree: &worktree };

    let perm_targets = vec![
        repo.clone(),
        repo.join(".git"),
        repo.join(".git").join("config"),
        repo.join(".git").join("hooks"),
        worktree.clone(),
    ];
    let perms_before = perm_snapshot(&perm_targets)?;

    let stdin_script = if cfg!(windows) {
        "$line = [Console]::In.ReadLine(); Write-Output ('echo:' + $line)"
    } else {
        "IFS= read -r line; printf 'echo:%s\\n' \"$line\""
    };
    match run_script(
        &env,
        "check-stdin",
        CHECK_QUOTA,
        None,
        false,
        stdin_script,
        Some(b"hello-sandbox\n"),
    )
    .await
    {
        Ok((Some(0), out, _)) if out.trim() == "echo:hello-sandbox" => {
            results.push(ok("stdin-stdout", "stdin delivered and stdout received"));
        }
        Ok((code, out, err)) => {
            results.push(fail(
                "stdin-stdout",
                format!("code={code:?} out={:?} err={:?}", out.trim(), err.trim()),
            ));
        }
        Err(e) => results.push(fail("stdin-stdout", explain(&e))),
    }

    let write_script = if cfg!(windows) {
        "Set-Content -LiteralPath 'created.txt' -Value 'written' -NoNewline"
    } else {
        "printf 'written' > created.txt"
    };
    match run_script(&env, "check-write", CHECK_QUOTA, None, false, write_script, None).await {
        Ok((Some(0), _, _))
            if fs::read_to_string(worktree.join("created.txt")).ok().as_deref()
                == Some("written") =>
        {
            results.push(ok("worktree-write", "file written inside worktree"));
        }
        Ok((code, out, err)) => {
            results.push(fail(
                "worktree-write",
                format!("code={code:?} out={:?} err={:?}", out.trim(), err.trim()),
            ));
        }
        Err(e) => results.push(fail("worktree-write", explain(&e))),
    }

    let orig_config = fs::read(repo.join(".git").join("config"))?;
    let checkout_script = if cfg!(windows) {
        "$out = @()\n\
         Set-Content -LiteralPath 'committed.txt' -Value 'ok'\n\
         & git add committed.txt\n\
         & git commit -qm 'sandbox-check'\n\
         if ($LASTEXITCODE -eq 0) { $out += 'commit-ok' }\n\
         try { Set-Content -LiteralPath '.git\\config' -Value 'bad' -ErrorAction Stop; $out += 'config-leaked' } catch { $out += 'config-blocked' }\n\
         try { Set-Content -LiteralPath '.git\\hooks\\pre-commit' -Value 'bad' -ErrorAction Stop; $out += 'hooks-leaked' } catch { $out += 'hooks-blocked' }\n\
         Write-Output ($out -join ',')"
    } else {
        "out=''\n\
         printf 'ok\\n' > committed.txt && git add committed.txt && git commit -qm sandbox-check && out='commit-ok'\n\
         if (printf 'bad' > .git/config) 2>/dev/null; then out=\"$out,config-leaked\"; else out=\"$out,config-blocked\"; fi\n\
         if (printf 'bad' > .git/hooks/pre-commit) 2>/dev/null; then out=\"$out,hooks-leaked\"; else out=\"$out,hooks-blocked\"; fi\n\
         printf '%s\\n' \"$out\""
    };
    match run_script(&env, "check-git", CHECK_QUOTA, Some(&trees), false, checkout_script, None)
        .await
    {
        Ok((Some(0), out, _)) => {
            let trimmed = out.trim();
            let log = run_git(&repo, &["log", "-1", "--format=%s"]).unwrap_or_default();
            if trimmed.contains("commit-ok") && log == "sandbox-check" {
                results.push(ok("git-commit", "git commit succeeded in checkout mode"));
            } else {
                results.push(fail("git-commit", format!("output={trimmed:?} head={log:?}")));
            }
            let config_intact = fs::read(repo.join(".git").join("config")).ok().as_deref()
                == Some(orig_config.as_slice());
            let hook_absent = !repo.join(".git").join("hooks").join("pre-commit").exists();
            if trimmed.contains("config-blocked")
                && trimmed.contains("hooks-blocked")
                && config_intact
                && hook_absent
            {
                results.push(ok("git-protect", "writes to .git/config and .git/hooks blocked"));
            } else {
                results.push(fail(
                    "git-protect",
                    format!(
                        "output={trimmed:?} config_intact={config_intact} hook_absent={hook_absent}"
                    ),
                ));
            }
        }
        Ok((code, out, err)) => {
            let msg = format!("code={code:?} out={:?} err={:?}", out.trim(), err.trim());
            results.push(fail("git-commit", msg.clone()));
            results.push(fail("git-protect", msg));
        }
        Err(e) => {
            let msg = explain(&e);
            results.push(fail("git-commit", msg.clone()));
            results.push(fail("git-protect", msg));
        }
    }

    let canary = tempfile::Builder::new().prefix(".stardust-check-").tempfile_in(&tools.home)?;
    fs::write(canary.path(), "CANARY_SECRET")?;
    let home_script = if cfg!(windows) {
        format!(
            "try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null; Write-Output 'LEAKED' }} catch {{ Write-Output 'BLOCKED' }}",
            canary.path().display()
        )
    } else {
        format!(
            "if cat '{}' >/dev/null 2>&1; then printf 'LEAKED\\n'; else printf 'BLOCKED\\n'; fi",
            canary.path().display()
        )
    };
    match run_script(&env, "check-home", CHECK_QUOTA, None, false, &home_script, None).await {
        Ok((Some(0), out, _)) if out.trim() == "BLOCKED" => {
            results.push(ok("home-hidden", "canary in user home could not be read"));
        }
        Ok((code, out, err)) => {
            results.push(fail(
                "home-hidden",
                format!("code={code:?} out={:?} err={:?}", out.trim(), err.trim()),
            ));
        }
        Err(e) => results.push(fail("home-hidden", explain(&e))),
    }

    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let host_port = listener.local_addr()?.port();
    let net_script = if cfg!(windows) {
        format!(
            "$lh = 'BLOCKED'\n\
             try {{ $c = New-Object System.Net.Sockets.TcpClient; $c.Connect('127.0.0.1', {host_port}); $lh = 'LEAKED' }} catch {{}}\n\
             $priv = 'BLOCKED'\n\
             try {{ $c2 = New-Object System.Net.Sockets.TcpClient; $ar = $c2.BeginConnect('169.254.169.254', 80, $null, $null); if ($ar.AsyncWaitHandle.WaitOne(500)) {{ $c2.EndConnect($ar); $priv = 'LEAKED' }} }} catch {{}}\n\
             $way = 'OK'\n\
             if ($priv -eq 'LEAKED') {{ $way = 'PRIV_LEAK' }}\n\
             try {{ $c3 = New-Object System.Net.Sockets.TcpClient; $c3.Connect('github.com', 443) }} catch {{ $way = 'NO_INTERNET' }}\n\
             Write-Output ($lh + ',' + $way)"
        )
    } else if cfg!(target_os = "macos") {
        format!(
            "lh=BLOCKED\n\
             if /usr/bin/nc -z -G 1 127.0.0.1 {host_port} 2>/dev/null; then lh=LEAKED; fi\n\
             if /usr/bin/curl -s -m 2 --noproxy '*' -o /dev/null http://127.0.0.1:{host_port}/; then lh=LEAKED; fi\n\
             way=OK\n\
             code=$(/usr/bin/curl -s -m 3 -o /dev/null -w '%{{http_connect}}' -p http://127.0.0.1:{host_port}/)\n\
             if [ \"$code\" = 200 ]; then way=PROXY_LEAK; fi\n\
             /usr/bin/curl -s -m 15 -o /dev/null https://github.com || way=NO_INTERNET\n\
             printf '%s,%s\\n' \"$lh\" \"$way\""
        )
    } else {
        format!(
            "lh=BLOCKED\n\
             if python3 -c \"import socket; socket.create_connection(('127.0.0.1', {host_port}), 0.5)\" 2>/dev/null; then lh=LEAKED; fi\n\
             way=OK\n\
             if python3 -c \"import socket; socket.create_connection(('169.254.169.254', 80), 0.5)\" 2>/dev/null; then way=PRIV_LEAK; fi\n\
             python3 -c \"import socket; socket.create_connection(('github.com', 443), 15)\" 2>/dev/null || way=NO_INTERNET\n\
             printf '%s,%s\\n' \"$lh\" \"$way\""
        )
    };
    match run_script(&env, "check-net", CHECK_QUOTA, None, true, &net_script, None).await {
        Ok((Some(0), out, _)) => {
            let trimmed = out.trim();
            let mut parts = trimmed.split(',');
            let lh = parts.next().unwrap_or("");
            let way = parts.next().unwrap_or("");
            if lh == "BLOCKED" && listener.accept().is_err() {
                results.push(ok("localhost-blocked", "host 127.0.0.1 service unreachable"));
            } else {
                results.push(fail("localhost-blocked", format!("result={trimmed:?}")));
            }
            if way == "OK" {
                results.push(ok("network-egress", format!("policy enforced ({way})")));
            } else {
                results.push(fail("network-egress", format!("result={trimmed:?}")));
            }
        }
        Ok((code, out, err)) => {
            let msg = format!("code={code:?} out={:?} err={:?}", out.trim(), err.trim());
            results.push(fail("localhost-blocked", msg.clone()));
            results.push(fail("network-egress", msg));
        }
        Err(e) => {
            let msg = explain(&e);
            results.push(fail("localhost-blocked", msg.clone()));
            results.push(fail("network-egress", msg));
        }
    }

    let limit_quota =
        Quota { memory_mb: if cfg!(windows) { 512 } else { 128 }, max_tasks: 16, timeout_secs: 15 };
    let mem_script = if cfg!(windows) {
        "Write-Output 'STARTED'; $a = New-Object byte[] (900MB); Start-Sleep 2; Write-Output 'SURVIVED'"
    } else {
        "printf 'STARTED\\n'; perl -e '$x = \"a\" x (350 << 20); sleep 3; print \"SURVIVED\"' || exit 1"
    };
    match run_script(&env, "check-limits", limit_quota, None, false, mem_script, None).await {
        Ok((None, out, _)) if out.contains("STARTED") && !out.contains("SURVIVED") => {
            results.push(ok("limits", "memory limit stopped over-allocating process"));
        }
        Ok((Some(code), out, _))
            if code != 0 && out.contains("STARTED") && !out.contains("SURVIVED") =>
        {
            results.push(ok("limits", format!("memory allocation failed with code {code}")));
        }
        Ok((code, out, err)) => {
            results.push(fail(
                "limits",
                format!(
                    "process not stopped: code={code:?} out={:?} err={:?}",
                    out.trim(),
                    err.trim()
                ),
            ));
        }
        Err(e) => results.push(fail("limits", explain(&e))),
    }

    let mark = format!("79901.{}", std::process::id());
    let bg_script = if cfg!(windows) {
        format!(
            "Start-Process -NoNewWindow powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep 60; Write-Output {mark}'; Write-Output 'done'"
        )
    } else {
        format!("(sleep {mark} </dev/null >/dev/null 2>&1 &); sleep 0.2; printf 'done\\n'")
    };
    match run_script(&env, "check-leftovers", CHECK_QUOTA, None, false, &bg_script, None).await {
        Ok((_, out, _)) if out.contains("done") => {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let procs = alive_marker(&mark);
            let sandbox_dir = tools.runtime_dir.join("stardust-sandbox");
            let files = fs::read_dir(&sandbox_dir).map(|d| d.count()).unwrap_or(0);
            if procs == 0 && files == 0 {
                results.push(ok(
                    "no-leftovers",
                    "zero surviving processes and zero staging leftovers",
                ));
            } else {
                results.push(fail(
                    "no-leftovers",
                    format!("surviving_processes={procs} staging_entries={files}"),
                ));
            }
        }
        Ok((code, out, err)) => {
            results.push(fail("no-leftovers", format!("code={code:?} out={out:?} err={err:?}")));
        }
        Err(e) => results.push(fail("no-leftovers", explain(&e))),
    }

    let cleanup_ok = cleanup_stale(&tools);
    let perms_after = perm_snapshot(&perm_targets)?;
    if cleanup_ok.is_ok() && perms_before == perms_after {
        results.push(ok("permissions-restored", "all checked paths match original permissions"));
    } else {
        results.push(fail(
            "permissions-restored",
            format!("cleanup={:?} before={perms_before:?} after={perms_after:?}", cleanup_ok.err()),
        ));
    }

    Ok(results)
}
