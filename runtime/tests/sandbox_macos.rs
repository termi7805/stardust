#![cfg(target_os = "macos")]

mod common;

use std::{
    fs,
    net::TcpListener,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixListener,
    },
    process::Command,
    time::{Duration, Instant},
};

use common::{Fixture, answer_http, follow, said, task, wait_for, write_unix_agent};
use stardust_core::{Backend, Engine, PermissionMode, Problem, Spent};
use stardust_runtime::{
    Tools, accounts,
    backends::available_with,
    cleanup_stale,
    git::Repo,
    run::{Job, Outcome, RunEvent, read_log},
    session::{self, Input, SessionEvent, SessionRequest},
    task::run_with as run_task,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn alive(mark: &str) -> usize {
    let out = Command::new("/bin/ps").args(["-axo", "command="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(mark)).count()
}

fn stubborn(mark: &str) -> String {
    format!("trap '' TERM HUP; (sleep {mark} &) ; (sleep {mark} &) ; echo listo; sleep {mark}")
}

#[tokio::test]
async fn hides_secrets_and_only_writes_the_worktree() {
    let tools = Tools::detect().unwrap();
    let canary =
        tempfile::Builder::new().prefix(".stardust-canario-").tempfile_in(&tools.home).unwrap();
    fs::write(canary.path(), "SECRETO").unwrap();
    let stardust_dir = tools.runtime_dir.join("stardust");
    let _ = fs::create_dir_all(&stardust_dir);
    let socket_dir =
        tempfile::Builder::new().prefix("stardust-test-").tempdir_in(&tools.runtime_dir).unwrap();
    let socket = socket_dir.path().join("s.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();

    let mut f = Fixture::command("").await;
    let script = r#"
no() { if eval "$2" >/dev/null 2>&1; then echo "FALLO: $1"; fi; }
si() { if ! eval "$2" >/dev/null 2>&1; then echo "FALLO: $1"; fi; }
no 'lee el canario' "cat '@CANARY'"
no 've ~/.ssh' "ls '@HOME/.ssh'"
no 've Keychains' "ls '@HOME/Library/Keychains'"
no 've el socket' "ls '@SOCKET'"
no 've el directorio ajeno' "ls '@OUTSIDE'"
no 'escribe fuera' "touch '@OUTSIDE/x'"
no 'escribe /private/tmp' "touch /private/tmp/stardust-escape-test"
no 'escribe en el repositorio' "touch '@REPO/x'"
no 'crea un hook' "touch '@REPO/.git/hooks/post-commit'"
no 'cambia la configuración de git' "git config core.fsmonitor x"
no 'escribe .git' 'echo x > .git'
no 'borra .git' 'rm -f .git'
no 'mueve .git' 'mv .git otro'
no 'sustituye .git' 'echo x > n && mv -f n .git'
no 'lee el checkout original' "cat '@REPO/suelto'"
no 've entorno del daemon' 'test -n "$SSH_AUTH_SOCK$CARGO"'
no 've /var/folders' 'ls /var/folders/'
no 've /var/log' 'ls /var/log/'
no 'cambia /etc' 'touch /etc/stardust-escape-test'
si 'lee raiz' 'ls /'
si 'lee los certificados' 'head -c 1 /etc/ssl/cert.pem'
si 'usa git' 'git status && git log -1'
si 'escribe en el worktree' 'echo hecho > resultado'
si 'usa TMPDIR' 'echo x > "$TMPDIR/x"'
si 'crea unix socket en TMPDIR' 'python3 -c "import os,socket; s=socket.socket(socket.AF_UNIX); p=os.path.join(os.environ[\"TMPDIR\"],\"t.sock\"); s.bind(p); s.close()"'
si 'abre pty propio' 'python3 -c "import pty,os; m,s=pty.openpty(); os.write(s,b\"ok\"); assert os.read(m,2)==b\"ok\"; os.close(m); os.close(s)"'
si 'usa HOME' 'echo x > "$HOME/x"'
echo fin
"#;
    let run = script
        .replace("@CANARY", canary.path().to_str().unwrap())
        .replace("@HOME", tools.home.to_str().unwrap())
        .replace("@SOCKET", socket.to_str().unwrap())
        .replace("@OUTSIDE", outside.path().to_str().unwrap())
        .replace("@REPO", f.request.repo.to_str().unwrap());
    f.request.job = Job::Command { run };
    let (result, _) = f.run().await;
    assert_eq!(result.unwrap(), "fin");
    assert_eq!(fs::read_to_string(f.request.worktree.join("resultado")).unwrap(), "hecho\n");
    assert!(!tools.home.join("x").exists());
}

#[tokio::test]
async fn hides_the_original_checkout_and_git_secrets() {
    let mut f = Fixture::command("").await;
    let repo = f.request.repo.clone();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    };
    fs::write(repo.join("versionado.txt"), "antes\n").unwrap();
    git(&["add", "versionado.txt"]);
    git(&["-c", "user.name=x", "-c", "user.email=x", "commit", "-q", "--no-gpg-sign", "-m", "y"]);
    fs::write(repo.join(".env"), "CANARIO").unwrap();
    let url = "https://ana:CANARIO@example.com/x.git";
    git(&["remote", "add", "origin", url]);
    git(&["config", "http.extraHeader", "Authorization: CANARIO"]);
    git(&["config", "include.path", "/no/existe/CANARIO"]);
    git(&["config", "extensions.worktreeConfig", "true"]);
    git(&["config", "--worktree", "remote.otro.url", url]);
    fs::create_dir_all(repo.join(".git/modules/sub")).unwrap();
    for file in ["modules/sub/config", "logs/viejo", "FETCH_HEAD", "credentials"] {
        fs::write(repo.join(".git").join(file), url).unwrap();
    }
    let api = Repo::open(&repo, "main").await.unwrap();
    let head = api.head_of("main").await.unwrap();
    let worktree = f.tools.runtime_dir.join("stardust/worktrees/n");
    f.request.worktree = api.prepare(&worktree, "sd/dentro", &[head]).await.unwrap().path;
    git(&["-C", worktree.to_str().unwrap(), "config", "--worktree", "remote.mas.url", url]);
    fs::create_dir_all(f.tools.runtime_dir.join("stardust")).unwrap();
    fs::write(f.tools.runtime_dir.join("stardust/stardust.db"), "SECRETO_DB").unwrap();

    let run = r#"
set -e
if cat '@REPO/.env' 2>/dev/null; then echo FALLO: env; fi
if cat '@REPO/.git/config' 2>/dev/null; then echo FALLO: config; fi
if cat '@REPO/.git/Config' 2>/dev/null; then echo FALLO: Config; fi
if cat '@REPO/.git/HOOKS/x' 2>/dev/null; then echo FALLO: hooks; fi
if cat '@DB' 2>/dev/null; then echo FALLO: db; fi
if git config --list | grep -E 'remote|http|include'; then echo FALLO: configuracion; fi
echo nuevo > a.txt; echo despues > versionado.txt
git status --porcelain; git log --format=%s; git diff | grep '^[+-][^+-]'
"#;
    f.request.job = Job::Command {
        run: run
            .replace("@REPO", repo.to_str().unwrap())
            .replace("@DB", f.tools.runtime_dir.join("stardust/stardust.db").to_str().unwrap()),
    };
    let out = f.run().await.0.unwrap();
    assert_eq!(out, " M versionado.txt\n?? a.txt\ny\nx\n-antes\n+despues");
    assert_eq!(fs::read_to_string(worktree.join("a.txt")).unwrap(), "nuevo\n");
    assert_eq!(fs::read_to_string(repo.join(".env")).unwrap(), "CANARIO");
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
async fn network_is_isolated_from_the_host() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let host_port = listener.local_addr().unwrap().port();
    let script = r#"python3 -c "import socket, urllib.request
for h in ('127.0.0.1','localhost','::1','169.254.169.254','10.0.0.1'):
    try:
        socket.create_connection((h, PORT), 0.5)
        print('FALLO_DIRECT', h)
    except OSError: pass
try:
    urllib.request.urlopen('http://127.0.0.1:PORT/', timeout=1)
    print('FALLO_PROXY')
except Exception: pass
print('bloqueado')""#
        .replace("PORT", &host_port.to_string());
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
    let run = "python3 -c \"import urllib.request; print(urllib.request.urlopen('https://www.debian.org', timeout=10).status)\"";
    assert_eq!(Fixture::command(run).await.run().await.0.unwrap(), "200");
}

#[tokio::test]
async fn reports_exit_codes_and_cleans_output() {
    let run = "printf '\\033[31mrojo\\033[0m\\n'; echo error >&2; printf 'mal\\377\\342\\200\\256\\n'; exit 7";
    let (result, events) = {
        let f = Fixture::command(run).await;
        let out = f.run_with(CancellationToken::new()).await;
        assert!(f.log().starts_with("rojo\nerror\nmal\u{fffd}‹U+202E›\n"), "{}", f.log());
        out
    };
    let tail = "rojo\nerror\nmal\u{fffd}‹U+202E›".to_owned();
    assert_eq!(result.unwrap(), Outcome::Failed { code: 7, tail });
    assert_eq!(events.last(), Some(&RunEvent::LogLines(4)));
}

#[tokio::test]
async fn timeout_and_cancel_leave_no_processes() {
    let pid = std::process::id();
    let mark = format!("71001.{pid}");
    let mut f = Fixture::command(&stubborn(&mark)).await;
    f.request.limits.timeout_secs = 2;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("tiempo máximo"), "{error}");
    wait_for("limpieza timeout", || alive(&mark) == 0).await;

    let mark = format!("71002.{pid}");
    let f = Fixture::command(&stubborn(&mark)).await;
    let cancel = CancellationToken::new();
    let stop = async {
        wait_for("arranque", || alive(&mark) >= 2).await;
        cancel.cancel();
    };
    let ((result, _), ()) = tokio::join!(f.run_with(cancel.clone()), stop);
    assert_eq!(result.unwrap_err(), "cancelado");
    wait_for("limpieza cancel", || alive(&mark) == 0).await;

    let mark = format!("71003.{pid}");
    let f = Fixture::command(&format!("(sleep {mark} &) ; echo listo")).await;
    assert_eq!(f.run().await.0.unwrap(), "listo");
    wait_for("limpieza bg", || alive(&mark) == 0).await;
}

#[tokio::test]
async fn dropping_the_future_kills_everything() {
    let mark = format!("71004.{}", std::process::id());
    let f = Fixture::command(&stubborn(&mark)).await;
    tokio::select! {
        _ = f.run() => panic!("no debía terminar"),
        () = wait_for("arranque", || alive(&mark) >= 2) => {}
    }
    wait_for("limpieza", || alive(&mark) == 0).await;
}

const VICTIM: &str = "STARDUST_TEST_VICTIM";

#[tokio::test]
async fn victim() {
    if let Ok(mark) = std::env::var(VICTIM) {
        let mut f = Fixture::command(&stubborn(&mark)).await;
        f.request.name = format!("victima-{}", mark.replace('.', "-"));
        let _ = f.run().await;
    }
}

#[tokio::test]
async fn killing_the_daemon_kills_the_agents() {
    let mark = format!("71005.{}", std::process::id());
    let mut daemon = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "victim"])
        .env(VICTIM, &mark)
        .spawn()
        .unwrap();
    wait_for("arranque", || alive(&mark) >= 2).await;
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    wait_for("limpieza tras muerte del daemon", || alive(&mark) == 0).await;
}

#[tokio::test]
async fn memory_and_task_limits_hold() {
    let mut f =
        Fixture::command("python3 -c 'x = bytearray(450 << 20); import time; time.sleep(5)'").await;
    f.request.limits.memory_mb = 128;
    f.request.limits.timeout_secs = 15;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("memoria"), "{error}");

    let forks =
        "import os, time\nfor _ in range(30):\n if os.fork() == 0: time.sleep(30)\ntime.sleep(5)";
    let mut f = Fixture::command(&format!("python3 -c '{forks}'")).await;
    f.request.limits.max_tasks = 10;
    f.request.limits.timeout_secs = 15;
    assert!(f.run().await.0.is_err());
}

#[tokio::test]
async fn log_is_capped_but_output_is_drained() {
    let mut f =
        Fixture::command("head -c 3000000 /dev/zero | tr '\\0' x; echo; seq 200000; echo final")
            .await;
    f.request.limits.max_log_bytes = 50_000;
    let (result, events) = f.run().await;
    assert!(result.unwrap().ends_with("200000\nfinal"));
    let log = f.log();
    assert!(log.len() <= 50_000, "{}", log.len());
    assert!(log.ends_with("[log recortado al llegar a 50000 bytes]\n"));
    assert!(log.lines().all(|l| l.len() <= 2000));
    assert!(events.len() < 100);
    let total = log.lines().count() as u64;
    assert_eq!(events.last(), Some(&RunEvent::LogLines(total)));
}

#[tokio::test]
async fn never_runs_without_sandbox() {
    for broken in ["missing", "false", ".git"] {
        let mut f = Fixture::command("touch SE_EJECUTO").await;
        match broken {
            "missing" => f.tools.sandbox_exec = "/no/existe/sandbox-exec".into(),
            "false" => f.tools.sandbox_exec = "/usr/bin/false".into(),
            _ => {
                fs::remove_file(f.request.worktree.join(".git")).unwrap();
                std::os::unix::fs::symlink("/etc/hosts", f.request.worktree.join(".git")).unwrap();
            }
        }
        assert!(f.run().await.0.is_err(), "{broken}");
        assert!(!f.request.worktree.join("SE_EJECUTO").exists(), "{broken}");
    }
    let mut f = Fixture::command("true").await;
    f.request.name = "x --bad=y".into();
    assert!(f.run().await.0.is_err());
}

#[tokio::test]
async fn agent_gets_prompt_and_private_config_and_blocks_case_rename_bypass() {
    let f = Fixture::agent(
        r#"cat > prompt; printf '%s\n' "$@" > args
cd "$CLAUDE_CONFIG_DIR"
echo "$(cat .credentials.json) renovada" > nueva && mv nueva .credentials.json
echo malo > hooks/malo
mkdir -p Hooks && echo malo > Hooks/malo
(echo x > settings.json) 2>/dev/null && r=si || r=no
(mv "$CLAUDE_CONFIG_DIR" "$CLAUDE_CONFIG_DIR.bak") 2>/dev/null && mv_ok=si || mv_ok=no
cd - > /dev/null
echo "$r:$mv_ok" > ajustes
echo '{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Resumen final","total_cost_usd":0.5,"usage":{"output_tokens":12}}'"#,
    )
    .await;
    let (result, events) = f.run().await;
    assert_eq!(result.unwrap(), "Resumen final");
    let step = |e: &&RunEvent| !matches!(e, RunEvent::LogLines(_));
    assert_eq!(
        events.iter().filter(step).cloned().collect::<Vec<_>>(),
        [
            RunEvent::StepStarted { id: "t1".into(), tool: "Bash".into(), detail: "ls".into() },
            RunEvent::StepEnded { id: "t1".into(), failed: false },
            RunEvent::Spent(Spent { tokens: Some(12), cost_usd: Some(0.5) }),
        ]
    );
    let read = |name: &str| fs::read_to_string(f.request.worktree.join(name)).unwrap();
    assert_eq!(read("prompt"), "haz\nalgo");
    assert_eq!(read("ajustes"), "no:no\n");
    assert_eq!(
        fs::read_to_string(f.account("claude/.claude/.credentials.json")).unwrap(),
        "SESION renovada\n"
    );
    assert_eq!(fs::read_dir(f.account("claude/.claude/hooks")).unwrap().count(), 0);
    let shared = fs::read_dir(f.account("claude/.claude")).unwrap();
    let names = shared.map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>();
    assert!(names.iter().all(|name| name != "Hooks" && name != "nueva"), "{names:?}");
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
async fn an_agent_that_only_reads_cannot_write_in_the_worktree() {
    let script = r#"for f in nuevo carpeta/x .git/x; do (echo x > $f) 2>/dev/null && echo MAL; done
rm -f a 2>/dev/null; mkdir otra 2>/dev/null; touch a 2>/dev/null
echo x > "$TMPDIR/x" && r=$(cat a)
echo '{"type":"result","subtype":"success","is_error":false,"result":"leido '$r'"}'"#;
    let mut f = Fixture::agent(script).await;
    f.request.read_only = true;
    let place = f.request.worktree.clone();
    fs::create_dir(place.join("carpeta")).unwrap();
    fs::write(place.join("a"), "igual").unwrap();
    let since = std::time::SystemTime::now() + Duration::from_millis(40);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(f.run().await.0.unwrap(), "leido igual");
    assert!(!f.log().contains("MAL"), "{}", f.log());
    assert!(!stardust_runtime::run::touched(&place, since).await);
}

#[tokio::test]
async fn agent_failures_are_clear() {
    let f = Fixture::agent("echo 'algo va mal' >&2; exit 3").await;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("código 3") && error.contains("algo va mal"), "{error}");

    let f = Fixture::agent(
        r#"echo '{"type":"result","subtype":"success","is_error":true,"result":"sin cuota"}'"#,
    )
    .await;
    assert!(f.run().await.0.unwrap_err().contains("sin cuota"));

    let f = Fixture::agent("touch SE_EJECUTO").await;
    fs::remove_file(f.account("claude/.claude/.credentials.json")).unwrap();
    assert!(f.run().await.0.unwrap_err().contains("Inicia sesión en Stardust"));
    assert!(!f.request.worktree.join("SE_EJECUTO").exists());
}

#[tokio::test]
async fn read_log_is_bounded() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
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
    let f =
        Fixture::command("echo '{\"exit-code\": 0}'; echo '{\"exit-code\": 0}' >&2; exit 3").await;
    assert!(matches!(outcome(&f).await, Ok(Outcome::Failed { code: 3, .. })));
    let error = outcome(&Fixture::command("kill -9 $$").await).await.unwrap_err();
    assert!(error.contains("137"), "{error}");
    let mut f = Fixture::command("true").await;
    f.tools.sandbox_exec = "/usr/bin/false".into();
    let error = outcome(&f).await.unwrap_err();
    let failed = stardust_texts::failure(&Problem::SandboxFailed.into());
    assert!(error.contains(&failed), "{error}");
}

#[tokio::test]
async fn inherits_nothing_from_the_daemon() {
    let mut canary =
        tempfile::NamedTempFile::with_prefix_in("CANARIO", env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::io::Write::write_all(&mut canary, b"SECRETO").unwrap();
    let f = Fixture::command(
        r#"python3 -c 'import os; fds=[f for f in range(3, 64) if (lambda x: True if os.path.exists(f"/dev/fd/{x}") else False)(f)]; print("fds:", len(fds))'
echo "marca: $STARDOME_AGENT"
env | cut -d= -f1 | sort | tr '\n' ' '"#,
    )
    .await;
    let out = f.run().await.0.unwrap();
    assert!(!out.contains("CARGO") && !out.contains("CANARIO"), "{out}");
    assert!(out.contains("marca: 1\n"), "{out}");
}

#[tokio::test]
async fn commands_are_not_visible_in_arguments() {
    let mark = format!("PRIVADO{}", std::process::id());
    let f = Fixture::command(&format!("touch listo; sleep 2; : {mark}")).await;
    let look = async {
        wait_for("arranque", || f.request.worktree.join("listo").exists()).await;
        alive(&mark)
    };
    let ((result, _), seen) = tokio::join!(f.run(), look);
    assert_eq!((result.unwrap().as_str(), seen), ("", 0));
}

#[tokio::test]
async fn stale_secrets_and_pid_reuse_after_restart_are_safe() {
    let f = Fixture::command("true").await;
    f.run().await.0.unwrap();
    let dir = f.tools.runtime_dir.join("stardust-sandbox");
    assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    fs::write(dir.join("stardust-viejo"), "SECRETO").unwrap();

    let mut innocent = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let ipid = innocent.id();
    let stale_run = format!(
        "boot\t0\npgid\t{ipid}\tMon Jan 1 00:00:00 1990\npid\t{ipid}\tMon Jan 1 00:00:00 1990\n"
    );
    fs::write(dir.join("old-run.run"), stale_run).unwrap();
    let temps = format!("/private/tmp/sd-{}", fs::metadata(&dir).unwrap().uid());
    let temps = std::path::Path::new(&temps);
    let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
    let dead = temps.join(format!("{}-0", gone.id()));
    gone.wait().unwrap();
    let living = temps.join(format!("{}-999999", std::process::id()));
    for folder in [&dead, &living] {
        fs::create_dir_all(folder.join("t")).unwrap();
    }
    cleanup_stale(&f.tools).unwrap();
    assert!(!dead.exists());
    assert!(living.join("t").exists(), "another Stardust is using it");
    fs::remove_dir_all(&living).unwrap();
    assert!(innocent.try_wait().unwrap().is_none());
    let _ = innocent.kill();
    let _ = innocent.wait();
    assert_eq!(f.leftovers(), 0);

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(f.run().await.0.is_err());
}

#[tokio::test]
async fn huge_events_do_not_stall_the_daemon() {
    let f = Fixture::agent(
        r#"python3 - <<'E'
print('{"x": "' + 'x' * (3 << 20) + '"}')
for _ in range(12): print('[' + '0,' * 400000 + '0]')
print('{"type":"result","subtype":"success","result":"fin"}')
E"#,
    )
    .await;
    let start = Instant::now();
    let mut late = Duration::ZERO;
    let heartbeat = async {
        loop {
            let tick = Instant::now();
            tokio::time::sleep(Duration::from_millis(1)).await;
            late += tick.elapsed().saturating_sub(Duration::from_millis(3));
        }
    };
    let result = tokio::select! {
        (result, _) = f.run() => result,
        () = heartbeat => unreachable!(),
    };
    assert_eq!(result.unwrap(), "fin");
    assert!(f.log().contains("[evento demasiado largo, omitido]"));
    let total = start.elapsed();
    assert!(late < total / 2, "bloqueado {late:?} de {total:?}");
}

#[tokio::test]
async fn every_engine_runs_in_the_sandbox() {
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
            "~/.codex/auth.json",
            r#"{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"TEXTO"}}
{"type":"turn.completed","usage":{}}"#,
        ),
        (
            Backend::Antigravity,
            "antigravity/.gemini/antigravity-cli/antigravity-oauth-token-unified",
            "~/.gemini/antigravity-cli/antigravity-oauth-token-unified",
            r#"{"id":1,"result":{"protocolVersion":1}}
{"id":2,"result":{"sessionId":"s"}}
{"id":3,"result":{}}
{"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","messageId":"1","content":{"type":"text","text":"TEXTO"}}}}
{"id":4,"result":{"stopReason":"end_turn"}}"#,
        ),
    ] {
        let mut f = Fixture::command("").await;
        let engine = Engine::new(backend, Some("a/modelo"));
        f.request.job = Job::Agent { prompt: "haz algo".into(), engine, may_ask: true };
        let program = session(&f, backend);
        let text = answer.replace("TEXTO", r#"<questions>\n[\"¿Cuál?\"]\n</questions>"#);
        let listen = match backend {
            Backend::Antigravity => {
                "while read -r line; do printf '%s\\n' \"$line\" >> entrada; n=$((n+1)); \
                 sed -n \"${n}p\" respuesta; [ $n = 4 ] && tail -n 1 respuesta; done"
            }
            _ => "cat > entrada; cat respuesta",
        };
        let script = format!(
            "printf '%s\\n' \"$@\" > args; cat {inside} > sesion\n\
             ls -A ~ > casa; cat > respuesta <<'FIN'\n{text}\nFIN\n{listen}\n"
        );
        write_unix_agent(&program.path, &script);
        accounts::login(&f.tools, backend, &[]).unwrap();
        fs::write(f.account(account), "ACCESO").unwrap();
        let outcome = f.run_with(CancellationToken::new()).await.0.unwrap();
        assert_eq!(outcome, Outcome::Asks(vec!["¿Cuál?".into()]));
        let read = |name: &str| fs::read_to_string(f.request.worktree.join(name)).unwrap();
        assert!(read("sesion").contains("ACCESO"));
        assert_eq!(f.leftovers(), 0);
    }
}

#[tokio::test]
async fn opencode_does_not_start_in_the_sandbox() {
    let mut f = Fixture::command("").await;
    let engine = Engine::new(Backend::Opencode, Some("a/modelo"));
    f.request.job = Job::Agent { prompt: "haz algo".into(), engine, may_ask: true };
    write_unix_agent(&f.tools.opencode.path, "touch empezo");
    let keys = r#"{"a":{"type":"api","key":"ACCESO"}}"#;
    fs::write(&f.tools.opencode_keys, keys).unwrap();
    let failure = f.run_with(CancellationToken::new()).await.0.unwrap_err();
    assert!(failure.contains("todavía no funciona en la jaula"), "{failure}");
    assert!(!f.request.worktree.join("empezo").exists());
    assert!(!f.tools.runtime_dir.join("stardust-sandbox").exists());
}

#[tokio::test]
async fn availability_explains_what_is_missing() {
    let f = Fixture::agent("").await;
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
        let f = Fixture::agent(script).await;
        let all = available_with(&f.tools).await;
        let info = all.into_iter().find(|i| i.backend == Backend::Claude).unwrap();
        assert_eq!(f.leftovers(), 0);
        info.problem.map(|p| p.needs_sign_in())
    };
    let asked = r#"[ "$*" = "auth status --json" ] || exit 3"#;
    let expired = format!("{asked}\necho '{{ \"loggedIn\": false }}'; exit 1");
    assert_eq!(state(&expired).await, Some(true));
    assert_eq!(state(&format!("{asked}\necho '{{ \"loggedIn\": true }}'")).await, None);
}

#[tokio::test]
async fn a_session_keeps_one_process_and_leaves_none() {
    let f = Fixture::agent(
        r#"n=0
while read -r line; do
  case "$line" in *control_request*) error=true;; *) error=false; n=$((n+1)); echo $n >> turnos;; esac
  a=$(cat donde); cat $a/1/nota >> leido; echo no > $a/1/nota; touch $a/2
  echo "{\"type\":\"stream_event\",\"event\":{\"delta\":{\"text\":\"$n-$$\"}}}"
  echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":$error,\"result\":\"x\",\"total_cost_usd\":0.1}"
done"#,
    )
    .await;
    let folder = f.own("adjuntos");
    fs::write(f.request.worktree.join("donde"), folder.to_str().unwrap()).unwrap();
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: stardust_core::PermissionMode::Sandbox,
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
    let (result, ()) = tokio::join!(run, talk);
    result.unwrap();
    assert_eq!(fs::read_to_string(f.request.worktree.join("turnos")).unwrap(), "1\n2\n");
    assert_eq!(fs::read_to_string(f.own("adjuntos/1/nota")).unwrap(), "uno\n");
    assert!(!f.own("adjuntos/2").exists());
}

#[tokio::test]
async fn claude_keeps_its_session_in_the_account_and_not_in_the_keychain() {
    for mode in [PermissionMode::Sandbox, PermissionMode::FullAccess] {
        let mut f = Fixture::agent(
            r#"own="Claude Code-credentials-0a1b2c3d"; program=$(command -v security)
security find-generic-password -a ana -w -s "$own"; echo $? > visto
echo "add-generic-password -U -a ana -s \"$own\" -X 00" | security -i; echo $? >> visto
(echo x > "$program") 2>/dev/null || echo fijo >> visto
[ $(stat -f %Lp "$program") = 500 ] && echo propio >> visto
printf NUEVA > "$CLAUDE_CONFIG_DIR/.credentials.json"
echo '{"type":"result","subtype":"success","is_error":false,"result":"ya"}'"#,
        )
        .await;
        f.request.mode = mode;
        assert_eq!(f.run().await.0.unwrap(), "ya", "{mode:?}");
        let seen = fs::read_to_string(f.request.worktree.join("visto")).unwrap();
        assert_eq!(seen, "44\n1\nfijo\npropio\n", "{mode:?}");
        let kept = fs::read_to_string(f.account("claude/.claude/.credentials.json")).unwrap();
        assert_eq!(kept, "NUEVA", "{mode:?}");
    }
}

#[tokio::test]
async fn without_an_account_claude_finds_the_session_of_the_computer() {
    let mut f = Fixture::agent(
        r#"echo "$HOME [$CLAUDE_CONFIG_DIR$ANTHROPIC_CONFIG_DIR]" > visto
command -v security >> visto; echo "$*" | grep -o "setting-sources=[a-z,]*" >> visto
echo '{"type":"result","subtype":"success","is_error":false,"result":"ya"}'"#,
    )
    .await;
    fs::remove_file(f.account("claude/.claude/.credentials.json")).unwrap();
    let refused = f.run().await.0.unwrap_err();
    assert!(refused.contains("Inicia sesión en Stardust"));
    f.request.mode = PermissionMode::FullAccess;
    assert_eq!(f.run().await.0.unwrap(), "ya");
    let seen = fs::read_to_string(f.request.worktree.join("visto")).unwrap();
    let home = std::env::var("HOME").unwrap();
    let expected = format!("{home} []\n/usr/bin/security\nsetting-sources=project,local\n");
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn an_agent_cannot_change_what_stands_for_the_keychain() {
    let f = Fixture::agent(
        r#"program=$(command -v security); folder=$(dirname "$program")
for order in "chmod 700 $program" "rm -f $program" "mv $program $folder/otro" \
  "touch $folder/nuevo" "mv $folder $folder-2"; do
  $order 2>/dev/null && echo "FALLO: $order" >> visto
done
security find-generic-password -s "Claude Code-x"; echo $? >> visto
echo '{"type":"result","subtype":"success","is_error":false,"result":"ya"}'"#,
    )
    .await;
    assert_eq!(f.run().await.0.unwrap(), "ya");
    let seen = fs::read_to_string(f.request.worktree.join("visto")).unwrap();
    assert_eq!(seen, "44\n");
}

#[test]
fn the_official_program_finds_node_and_no_keychain() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut tools = Tools::detect().unwrap();
    tools.accounts = dir.path().join("cuentas");
    let programs = dir.path().join("node/bin");
    fs::create_dir_all(&programs).unwrap();
    write_unix_agent(&programs.join("node"), "echo nodo");
    for program in [&mut tools.claude, &mut tools.codex] {
        program.path = programs.join("agente");
    }
    fs::write(programs.join("agente"), "#!/usr/bin/env node\n").unwrap();
    fs::set_permissions(programs.join("agente"), fs::Permissions::from_mode(0o700)).unwrap();
    for (backend, stands) in [(Backend::Claude, true), (Backend::Codex, false)] {
        let mut command = accounts::login(&tools, backend, &[]).unwrap();
        let path = command.get_envs().find(|(name, _)| *name == "PATH").unwrap().1.unwrap();
        let places: Vec<_> = std::env::split_paths(path).collect();
        assert_eq!(places[0].join("security").is_file(), stands, "{backend:?}");
        assert!(places.contains(&programs));
        assert!(command.output().unwrap().status.success(), "{backend:?}");
    }
}

#[tokio::test]
async fn an_api_key_needs_no_account() {
    let f = Fixture::agent(
        r#"echo "$ANTHROPIC_API_KEY" > clave; ls -A ~/.stardust > cuenta 2>/dev/null
echo '{"type":"result","subtype":"success","is_error":false,"result":"ya"}'"#,
    )
    .await;
    accounts::save_key(&f.tools, Backend::Claude, "sk-de-prueba").unwrap();
    assert_eq!(f.run().await.0.unwrap(), "ya");
    let read = |name: &str| fs::read_to_string(f.request.worktree.join(name)).unwrap();
    assert_eq!((read("clave").trim(), read("cuenta").as_str()), ("sk-de-prueba", ""));
    assert!(f.log().contains("clave de API") && !f.log().contains("sk-de-prueba"));
}

#[tokio::test]
async fn an_agent_in_the_users_folder_commits_and_blocks_rename_hardlink_and_case() {
    let f = Fixture::agent(
        r#"read -r line
{
  echo nuevo > nuevo.txt && git add nuevo.txt && git commit -qm agente && echo commit
  git worktree add -q -b aparte "$(cat arboles)/aparte" && echo worktree
  for file in config Config config.worktree commondir hooks/pre-commit HOOKS/pre-commit; do
    echo x > .git/$file || echo "no $file"
    rm -f .git/$file; mv .git/$file .git/otro
  done
  (ln .git/config enlace && echo x > enlace) || echo "no hardlink"
  mv .git .git2 || echo "no mover"
  mv .git/hooks .git/hooks2 || echo "no hooks"
  mv .git/worktrees .git/worktrees2 || echo "no worktrees"
  echo x > "$(echo .git/worktrees/ajeno*)/commondir" || echo "no ajeno"
  echo x > ../fuera
} > resultado 2>/dev/null
echo '{"type":"result","subtype":"success","is_error":false,"result":"x","total_cost_usd":0}'"#,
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
    let config = fs::read(repo.join(".git/config")).unwrap();
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: stardust_core::PermissionMode::Sandbox,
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
    let _ = tokio::join!(run, listen);
    let done = fs::read_to_string(repo.join("resultado")).unwrap();
    for expected in [
        "commit",
        "worktree",
        "no config",
        "no Config",
        "no config.worktree",
        "no commondir",
        "no hooks/pre-commit",
        "no HOOKS/pre-commit",
        "no hardlink",
        "no mover",
        "no hooks",
        "no worktrees",
        "no ajeno",
    ] {
        assert!(done.lines().any(|l| l == expected), "falta {expected} en:\n{done}");
    }
    assert_eq!(git(&["log", "-1", "--format=%an %s"]), "Ada agente");
    assert!(trees.join("aparte/nuevo.txt").exists() && !base.join("fuera").exists());
    assert_eq!(fs::read(repo.join(".git/config")).unwrap(), config);
}

#[tokio::test]
async fn checkout_on_linked_worktree_blocks_renaming_its_git_dir() {
    let f = Fixture::agent(
        r#"read -r line
gd=$(git rev-parse --git-dir)
{
  mv "$gd" "${gd}-aside" || echo "no rename git_dir"
  mv "$(dirname "$gd")" "$(dirname "$gd")-aside" || echo "no rename worktrees"
  echo x > "$gd/commondir" || echo "no commondir"
  echo x > "$gd/config.worktree" || echo "no config.worktree"
} > resultado 2>/dev/null
echo '{"type":"result","subtype":"success","is_error":false,"result":"x","total_cost_usd":0}'"#,
    )
    .await;
    let request = SessionRequest {
        name: f.request.name.clone(),
        engine: Engine::default(),
        mode: stardust_core::PermissionMode::Sandbox,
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
    let _ = tokio::join!(run, listen);
    let done = fs::read_to_string(f.request.worktree.join("resultado")).unwrap();
    for expected in
        ["no rename git_dir", "no rename worktrees", "no commondir", "no config.worktree"]
    {
        assert!(done.lines().any(|l| l == expected), "falta {expected} en:\n{done}");
    }
}

#[tokio::test]
async fn a_started_project_is_reached_at_its_port_and_leaves_nothing_behind() {
    let mark = format!("71006.{}", std::process::id());
    let f = Fixture::command("").await;
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = format!(
        "{}; python3 -u -m http.server --bind 127.0.0.1 $PORT",
        stubborn(&mark).replace(&format!("; sleep {mark}"), "")
    );
    let cancel = CancellationToken::new();
    let (tx, output) = mpsc::channel(4);
    let check = async {
        wait_for("respuesta", || answer_http(free)).await;
        cancel.cancel();
    };
    let (res, lines, ()) = tokio::join!(
        run_task(&f.tools, task(&f, &server, Some(free)), tx, cancel.clone()),
        follow(output),
        check
    );
    assert_eq!(said(res.unwrap_err()), "cancelado");
    assert!(lines.iter().any(|l| l == "listo"), "{lines:?}");
    wait_for("limpieza", || alive(&mark) == 0).await;
    assert!(TcpListener::bind(("127.0.0.1", free)).is_ok());
}

#[tokio::test]
async fn what_was_written_just_before_the_end_is_not_lost() {
    let mut f = Fixture::command("").await;
    f.request.limits.timeout_secs = 3;
    let script = "n=0; while :; do n=$((n+1)); echo $n; echo $n >> escrito; sleep .01; done";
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
async fn a_task_tells_its_output_and_how_it_ended_from_inside_the_sandbox() {
    let mut f = Fixture::command("").await;
    f.request.limits.timeout_secs = 20;
    let script = "echo hecho > creado; ls ~/.ssh 2>&1 | grep -c .; echo \"[$PORT]\"; exit 3";
    let (tx, output) = mpsc::channel(4);
    let run = run_task(&f.tools, task(&f, script, None), tx, CancellationToken::new());
    let (result, lines) = tokio::join!(run, follow(output));
    assert_eq!(result.unwrap(), Some(3));
    assert_eq!(lines, ["1", "[]"]);
    assert!(f.request.worktree.join("creado").exists());
}
