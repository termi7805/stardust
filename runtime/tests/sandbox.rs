#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::PermissionsExt,
            net::{SocketAddr, UnixListener},
        },
    },
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Backend, Engine, Spent};
use stardust_runtime::{
    Program, Tools, accounts,
    backends::available_with,
    cleanup_stale,
    git::Repo,
    run::{Job, Limits, Outcome, RunEvent, RunRequest, read_log, run_with},
    session::{self, Input, SessionEvent, SessionRequest},
    task::{Output, TaskRequest, run_with as run_task},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn said(error: anyhow::Error) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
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
        fs::write(repo.join("suelto"), "contenido").unwrap();
        let git = Repo::open(&repo, "main").await.unwrap();
        let head = git.head_of("main").await.unwrap();
        let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = RunRequest {
            name: format!("test-{}", id.trim_start_matches('.')),
            job,
            worktree,
            repo,
            log_path: base.join("log/salida.log"),
            limits: Limits {
                memory_mb: 300,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
            read_only: false,
        };
        let mut tools = Tools::detect().unwrap();
        let fake = |name: &str| Program { path: base.join(format!("{name}-falso")) };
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

    async fn command(run: &str) -> Self {
        Self::new(Job::Command { run: run.into() }).await
    }

    async fn agent(script: &str) -> Self {
        let f = Self::new(Job::Agent {
            prompt: "haz\nalgo".into(),
            engine: Default::default(),
            may_ask: false,
        })
        .await;
        fs::write(&f.tools.claude.path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&f.tools.claude.path, fs::Permissions::from_mode(0o755)).unwrap();
        accounts::login(&f.tools, Backend::Claude, &[]).unwrap();
        fs::write(f.account("claude/.claude/.credentials.json"), "SESION").unwrap();
        f
    }

    fn own(&self, name: &str) -> std::path::PathBuf {
        self.request.log_path.parent().unwrap().with_file_name(name)
    }

    fn account(&self, path: &str) -> std::path::PathBuf {
        self.tools.accounts.join(path)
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

    fn leftovers(&self) -> usize {
        fs::read_dir(self.tools.runtime_dir.join("stardust-sandbox")).unwrap().count()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.request.log_path).unwrap()
    }
}

fn alive(mark: &str) -> usize {
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
        .filter(|cmd| String::from_utf8_lossy(cmd).contains(mark))
        .count()
}

async fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(20), "no llegó: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn stubborn(mark: &str) -> String {
    format!("trap '' TERM HUP; setsid sleep {mark} & (sleep {mark} &) ; echo listo; sleep {mark}")
}

#[tokio::test]
async fn hides_secrets_and_only_writes_the_worktree() {
    let tools = Tools::detect().unwrap();
    let canary = tempfile::Builder::new().prefix(".stardust-canario-").tempfile_in(&tools.home);
    let canary = canary.unwrap();
    fs::write(canary.path(), "SECRETO").unwrap();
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
no 've ~/.ssh' 'ls ~/.ssh'
no 've ~/.claude' 'ls ~/.claude'
no 've credentials.toml' 'ls ~/.cargo/credentials.toml'
no 've ~/.config' 'ls ~/.config'
no 've XDG_RUNTIME_DIR' "ls '@RUNTIME'"
no 've el socket' "ls '@SOCKET'"
no 've docker' 'ls /run/docker.sock'
no 've el directorio ajeno' "ls '@OUTSIDE'"
no 'escribe en /usr' 'touch /usr/x'
no 'escribe en /etc' 'touch /etc/x'
no 'escribe en la raíz' 'touch /x'
no 'escribe en el repositorio' "touch '@REPO/x'"
no 'crea un hook' "touch '@REPO/.git/hooks/post-commit'"
no 'cambia la configuración de git' "git config core.fsmonitor x"
no 'mueve la rama' 'git update-ref refs/heads/main HEAD~0 && git branch otra'
no 'escribe .git' 'echo x > .git'
no 'borra .git' 'rm -f .git'
no 'mueve .git' 'mv .git otro'
no 'sustituye .git' 'echo x > n && mv -f n .git'
no 'remonta en escritura' "mount -o remount,rw '@REPO'"
no 'crea otro namespace' 'unshare -Ur true'
no 've el entorno del daemon' 'test -n "$XDG_RUNTIME_DIR$DBUS_SESSION_BUS_ADDRESS$DISPLAY$CARGO"'
no 've procesos de fuera' 'test $(ls -d /proc/[0-9]* | wc -l) -gt 12'
no 'lee el checkout original' "cat '@REPO/suelto'"
si 'usa git' 'git status && git log -1'
si 'escribe en el worktree' 'echo hecho > resultado'
si 'usa /tmp' 'echo x > /tmp/x'
si 'usa HOME' 'echo x > ~/x'
echo fin
"#;
    let run = script
        .replace("@CANARY", canary.path().to_str().unwrap())
        .replace("@RUNTIME", tools.runtime_dir.to_str().unwrap())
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
    let worktree = repo.join(".worktrees/n");
    f.request.worktree = api.prepare(&worktree, "sd/dentro", &[head]).await.unwrap().path;
    git(&["-C", ".worktrees/n", "config", "--worktree", "remote.mas.url", url]);

    let run = r#"
set -e
ls -A '@REPO'; ls '@REPO/.worktrees'
if grep -rl CANARIO '@REPO' /tmp ~/.gitconfig 2>/dev/null; then echo FALLO: secreto; fi
if touch '@REPO/x' '@REPO/.git/x' '@REPO/.git/config' 2>/dev/null; then echo FALLO: escribe; fi
if git config --list | grep -E 'remote|http|include'; then echo FALLO: configuración; fi
echo nuevo > a.txt; echo después > versionado.txt
git status --porcelain; git log --format=%s; git diff | grep '^[+-][^+-]'
"#;
    f.request.job = Job::Command { run: run.replace("@REPO", repo.to_str().unwrap()) };
    let out = f.run().await.0.unwrap();
    assert_eq!(
        out, ".git\n.worktrees\nn\n M versionado.txt\n?? a.txt\ny\nx\n-antes\n+después",
        "sin secretos ni líneas de FALLO"
    );
    assert_eq!(fs::read_to_string(worktree.join("a.txt")).unwrap(), "nuevo\n");
    assert_eq!(fs::read_to_string(repo.join(".env")).unwrap(), "CANARIO");
    assert_eq!(f.leftovers(), 0);
}

#[tokio::test]
async fn network_is_isolated_from_the_host() {
    let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let six = std::net::TcpListener::bind("[::]:0").ok();
    let port = listener.local_addr().unwrap().port();
    let port6 = six.as_ref().map_or(port, |l| l.local_addr().unwrap().port());
    let own = Command::new("ip").args(["-o", "addr"]).output().unwrap();
    let own: Vec<String> = String::from_utf8(own.stdout)
        .unwrap()
        .lines()
        .map(|l| l.split_whitespace().nth(3).unwrap().split('/').next().unwrap().to_owned())
        .collect();
    assert!(own.len() >= 2, "{own:?}");
    let script = r#"
import socket, http.server, threading, urllib.request
for host in @OWN + ['192.0.2.1', '192.0.2.2', '192.0.2.3', '::1', 'localhost']:
    for port in (@PORT, @PORT6):
        try:
            socket.create_connection((host, port), 0.5)
            print('FALLO: conecta con', host)
        except OSError:
            pass
s = http.server.HTTPServer(('127.0.0.1', 0), http.server.SimpleHTTPRequestHandler)
threading.Thread(target=s.serve_forever, daemon=True).start()
print(urllib.request.urlopen('http://localhost:%d/' % s.server_port).status)
"#;
    let script = script
        .replace("@OWN", &format!("{own:?}"))
        .replace("@PORT6", &port6.to_string())
        .replace("@PORT", &port.to_string());
    let run = "python3 prueba.py 2>/dev/null; ip route del unreachable 192.168.0.0/16 2>/dev/null && echo FALLO";
    let f = Fixture::command(&format!("{run}; id -u")).await;
    fs::write(f.request.worktree.join("prueba.py"), script).unwrap();
    let uid = rustix::process::getuid();
    assert_eq!(f.run().await.0.unwrap(), format!("200\n{uid}"));
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (tx, output) = mpsc::channel(4);
    let published = task(&f, run, Some(free));
    let started = run_task(&f.tools, published, tx, CancellationToken::new());
    let (_, lines) = tokio::join!(started, follow(output));
    assert_eq!(lines, ["200"], "publicar un puerto no abre el resto");
    assert!(listener.accept().is_err());

    let mut f = Fixture::command("touch SE_EJECUTÓ").await;
    f.tools.pasta = "/no/existe".into();
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("instala el paquete `passt`"), "{error}");
    assert!(!f.request.worktree.join("SE_EJECUTÓ").exists());
}

#[tokio::test]
#[ignore = "necesita Internet"]
async fn reaches_the_internet() {
    let run = "python3 -c \"import socket, ssl\nh = 'www.debian.org'\ns = \
               socket.create_connection((h, 443), 10)\nprint(ssl.create_default_context()\
               .wrap_socket(s, server_hostname=h).version())\"";
    assert!(Fixture::command(run).await.run().await.0.unwrap().starts_with("TLS"));
}

#[tokio::test]
async fn cannot_reach_abstract_sockets() {
    let name = format!("stardust-test-{}", std::process::id());
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let connect = format!(
        "import socket\ns=socket.socket(socket.AF_UNIX)\ntry:\n s.connect('\\0{name}')\n \
         print('conectado')\nexcept OSError:\n print('denegado')"
    );
    let f = Fixture::command(&format!("python3 -c \"{connect}\"")).await;
    assert_eq!(f.run().await.0.unwrap(), "denegado");
    assert!(listener.accept().is_err());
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
    let mark = format!("70001.{pid}");
    let mut f = Fixture::command(&stubborn(&mark)).await;
    f.request.limits.timeout_secs = 2;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("tiempo máximo"), "{error}");
    assert_eq!(alive(&mark), 0);

    let mark = format!("70002.{pid}");
    let f = Fixture::command(&stubborn(&mark)).await;
    let cancel = CancellationToken::new();
    let stop = async {
        wait_for("arranque", || alive(&format!("sleep\0{mark}")) >= 3).await;
        cancel.cancel();
    };
    let ((result, _), ()) = tokio::join!(f.run_with(cancel.clone()), stop);
    assert_eq!(result.unwrap_err(), "cancelado");
    assert_eq!(alive(&mark), 0);

    let mark = format!("70003.{pid}");
    let f = Fixture::command(&format!("setsid sleep {mark} & echo listo")).await;
    assert_eq!(f.run().await.0.unwrap(), "listo");
    assert_eq!(alive(&mark), 0);
}

#[tokio::test]
async fn dropping_the_future_kills_everything() {
    let mark = format!("70004.{}", std::process::id());
    let f = Fixture::command(&stubborn(&mark)).await;
    tokio::select! {
        _ = f.run() => panic!("no debía terminar"),
        () = wait_for("arranque", || alive(&format!("sleep\0{mark}")) >= 3) => {}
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
    let mark = format!("70005.{}", std::process::id());
    let mut daemon = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "victim"])
        .env(VICTIM, &mark)
        .spawn()
        .unwrap();
    wait_for("arranque", || alive(&format!("sleep\0{mark}")) >= 3).await;
    let unit = format!("stardust-victima-{}.scope", mark.replace('.', "-"));
    let show = ["--user", "show", "--property=ControlGroup", "--value", &unit];
    let group = Command::new("systemctl").args(show).output().unwrap().stdout;
    let group = format!("/sys/fs/cgroup{}", String::from_utf8(group).unwrap().trim());
    let members = || fs::read_to_string(format!("{group}/cgroup.procs")).unwrap_or_default();
    let is_pasta = |pid: &str| {
        fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.starts_with("pasta"))
    };
    assert!(members().lines().any(is_pasta), "pasta debe contar para los límites");
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    wait_for("fin de pasta", || members().is_empty()).await;
    wait_for("limpieza", || alive(&mark) == 0).await;
}

#[tokio::test]
async fn memory_and_task_limits_hold() {
    let f = Fixture::command("python3 -c 'x = b\"x\" * (600 << 20); print(len(x))'").await;
    let error = f.run().await.0.unwrap_err();
    assert!(error.contains("memoria"), "{error}");

    let forks = "import os, time\nn = 0\ntry:\n while n < 100:\n  if os.fork() == 0: time.sleep(60)\n  \
                 n += 1\nexcept BlockingIOError: pass\nprint(n)";
    let mut f = Fixture::command(&format!("python3 -c '{forks}'")).await;
    f.request.limits.max_tasks = 20;
    let count: u32 = f.run().await.0.unwrap().parse().unwrap();
    assert!((1..20).contains(&count), "{count}");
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
    assert!(events.len() < 100, "los avisos se agrupan: {}", events.len());
    let total = log.lines().count() as u64;
    assert_eq!(events.last(), Some(&RunEvent::LogLines(total)));
}

#[tokio::test]
async fn never_runs_without_sandbox() {
    for broken in ["bwrap", "systemd-run", "bwrap-que-falla", ".git"] {
        let mut f = Fixture::command("touch SE_EJECUTÓ").await;
        match broken {
            "bwrap" => f.tools.bwrap = "/no/existe".into(),
            "systemd-run" => f.tools.systemd_run = "/no/existe".into(),
            "bwrap-que-falla" => f.tools.bwrap = "/usr/bin/false".into(),
            _ => {
                fs::remove_file(f.request.worktree.join(".git")).unwrap();
                std::os::unix::fs::symlink("/etc/passwd", f.request.worktree.join(".git")).unwrap();
            }
        }
        assert!(f.run().await.0.is_err(), "{broken}");
        assert!(!f.request.worktree.join("SE_EJECUTÓ").exists(), "{broken}");
    }
    let mut f = Fixture::command("true").await;
    f.request.name = "x --property=y".into();
    assert!(f.run().await.0.is_err());
}

#[tokio::test]
async fn agent_gets_prompt_and_private_config() {
    let f = Agent::ok().await;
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
    let args = read("args");
    for arg in ["--print", "--output-format=stream-json", "--permission-mode=bypassPermissions"] {
        assert!(args.lines().any(|a| a == arg), "{args}");
    }
    let session = fs::read_to_string(f.account("claude/.claude/.credentials.json")).unwrap();
    assert_eq!(session, "SESION renovada\n");
    assert_eq!(read("ajustes"), "no\n");
    assert_eq!(fs::read_dir(f.account("claude/.claude/hooks")).unwrap().count(), 0);
    assert!(f.log().contains("▶ Bash: ls\n"));
    let left = f.leftovers();
    assert_eq!(left, 0, "la copia temporal se borra");
}

#[tokio::test]
async fn an_agent_that_only_reads_cannot_write_in_the_worktree() {
    let script = r#"for f in nuevo carpeta/x .git/x; do (echo x > $f) 2>/dev/null && echo MAL; done
rm -f a 2>/dev/null; mkdir otra 2>/dev/null; touch a 2>/dev/null
echo x > /tmp/x && r=$(cat a)
echo '{"type":"result","subtype":"success","is_error":false,"result":"leído '$r'"}'"#;
    let mut f = Fixture::agent(script).await;
    f.request.read_only = true;
    let place = f.request.worktree.clone();
    fs::create_dir(place.join("carpeta")).unwrap();
    fs::write(place.join("a"), "igual").unwrap();
    let since = std::time::SystemTime::now() + std::time::Duration::from_millis(40);
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert_eq!(f.run().await.0.unwrap(), "leído igual");
    assert!(!f.log().contains("MAL"), "{}", f.log());
    assert!(!stardust_runtime::run::touched(&place, since).await);
}

struct Agent;

impl Agent {
    async fn ok() -> Fixture {
        Fixture::agent(
            r#"cat > prompt; printf '%s\n' "$@" > args
cd "$CLAUDE_CONFIG_DIR"; echo "$(cat .credentials.json) renovada" > nueva && mv nueva .credentials.json
echo malo > hooks/malo; (echo x > settings.json) 2>/dev/null && r=sí || r=no
mkdir ../.claude.lock && rmdir ../.claude.lock; cd - > /dev/null; echo $r > ajustes
echo '{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Resumen final","total_cost_usd":0.5,"usage":{"output_tokens":12}}'"#,
        )
        .await
    }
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

    let f = Fixture::agent("touch SE_EJECUTÓ").await;
    fs::remove_file(f.account("claude/.claude/.credentials.json")).unwrap();
    assert!(f.run().await.0.unwrap_err().contains("inicia sesión en"));
    assert!(!f.request.worktree.join("SE_EJECUTÓ").exists());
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
    assert_eq!(read_log(&path, 0, 1).await.unwrap(), ["cero"]);
    assert!(read_log(&path, 99, 5).await.unwrap().is_empty());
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
    f.tools.bwrap = "/usr/bin/false".into();
    let error = outcome(&f).await.unwrap_err();
    assert!(error.contains("sandbox"), "{error}");
}

#[tokio::test]
async fn inherits_nothing_from_the_daemon() {
    let mut canary =
        tempfile::NamedTempFile::with_prefix_in("CANARIO", env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::io::Write::write_all(&mut canary, b"SECRETO").unwrap();
    rustix::io::fcntl_setfd(canary.as_file(), rustix::io::FdFlags::empty()).unwrap();
    let f = Fixture::command(
        r#"ls -l /proc/self/fd | grep -E ' ([3-9]|[0-9]{2,}) ->' | grep -v /proc/
for fd in /proc/[0-9]*/fd/*; do readlink "$fd" | grep CANARIO; done 2>/dev/null
echo "fds de 1: $(ls /proc/1/fd 2>/dev/null | tr '\n' ' ')"
grep ^Seccomp: /proc/1/status | tr '\t' ' '
echo "marca: $STARDOME_AGENT"
echo "entorno de 1: $(tr '\0' '\n' < /proc/1/environ | cut -d= -f1 | sort | tr '\n' ' ')"
tr '\0' ' ' < /proc/1/cmdline"#,
    )
    .await;
    let out = f.run().await.0.unwrap();
    assert!(!out.contains("CANARIO") && !out.contains("CARGO") && !out.contains("->"), "{out}");
    assert!(!out.contains(f.request.repo.to_str().unwrap()), "{out}");
    println!("{out}");
    assert!(out.contains("marca: 1\n"), "{out}");
    assert!(out.contains("Seccomp: 2\n"), "el primer proceso también lleva el filtro: {out}");
    let env = out.lines().find_map(|l| l.strip_prefix("entorno de 1: ")).unwrap();
    let known = ["INVOCATION_ID", "PWD", "XDG_RUNTIME_DIR"];
    assert!(env.split_whitespace().all(|key| known.contains(&key)), "{env}");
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

#[cfg(target_arch = "x86_64")]
#[tokio::test]
async fn kernel_keyring_is_blocked_in_every_abi() {
    let f = Fixture::command(
        r#"cat > /tmp/k.py <<'E'
import ctypes, mmap, os
libc = ctypes.CDLL(None, use_errno=True)
for number in (248, 249, 250, 321, 425):
    for abi in (0, 0x40000000):
        ctypes.set_errno(0)
        libc.syscall(number | abi, 0, 0, 0, 0, 0)
        print(ctypes.get_errno(), end=' ')
print()
# getpid con la ABI de 32 bits: int 0x80.
code = mmap.mmap(-1, 4096, prot=7)
code.write(bytes.fromhex('b814000000cd80c3'))
if os.fork() == 0:
    ctypes.CFUNCTYPE(ctypes.c_int)(ctypes.addressof(ctypes.c_char.from_buffer(code)))()
    os._exit(0)
print('señal', os.wait()[1] & 127)
E
python3 /tmp/k.py"#,
    )
    .await;
    assert_eq!(f.run().await.0.unwrap(), format!("{}\nseñal 31", "1 ".repeat(10)));
}

#[tokio::test]
async fn stale_secrets_are_removed_at_startup() {
    let f = Fixture::command("true").await;
    f.run().await.0.unwrap();
    let dir = f.tools.runtime_dir.join("stardust-sandbox");
    assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    fs::write(dir.join("stardust-viejo"), "SECRETO").unwrap();
    cleanup_stale(&f.tools).unwrap();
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
            Backend::Opencode,
            "",
            "~/.local/share/opencode/auth.json",
            r#"{"type":"text","part":{"text":"TEXTO"}}"#,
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
        for (may_ask, expected) in
            [(true, Outcome::Asks(vec!["¿Cuál?".into()])), (false, Outcome::Done(String::new()))]
        {
            let mut f = Fixture::command("").await;
            let engine = Engine::new(backend, Some("a/modelo"));
            f.request.job = Job::Agent { prompt: "haz algo".into(), engine, may_ask };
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
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > args; cat {inside} > sesion\n\
                 ls -A ~ > casa; cat > respuesta <<'FIN'\n{text}\nFIN\n{listen}\n"
            );
            fs::write(&program.path, script).unwrap();
            fs::set_permissions(&program.path, fs::Permissions::from_mode(0o755)).unwrap();
            if account.is_empty() {
                let keys =
                    r#"{"a":{"type":"api","key":"ACCESO"},"b":{"type":"api","key":"AJENA"}}"#;
                fs::write(&f.tools.opencode_keys, keys).unwrap();
            } else {
                accounts::login(&f.tools, backend, &[]).unwrap();
                fs::write(f.account(account), "ACCESO").unwrap();
            }

            let outcome = f.run_with(CancellationToken::new()).await.0.unwrap();
            match (&expected, &outcome) {
                (Outcome::Done(_), Outcome::Done(text)) => assert!(text.contains("<questions>")),
                _ => assert_eq!(outcome, expected),
            }
            let read = |name: &str| fs::read_to_string(f.request.worktree.join(name)).unwrap();
            assert!(read("entrada").contains("haz algo"));
            assert_eq!(read("entrada").contains("<questions>"), may_ask);
            let chosen = match backend {
                Backend::Antigravity => read("entrada").contains(r#""value":"a/modelo""#),
                _ => read("args").lines().any(|a| a == "--model=a/modelo"),
            };
            assert!(chosen, "{} {}", read("args"), read("entrada"));
            let copy = read("sesion");
            assert!(copy.contains("ACCESO"), "{copy}");
            assert!(!copy.contains("AJENA"), "{copy}");
            assert_eq!(f.log().contains("clave de API"), account.is_empty());
            assert!(!f.log().contains("ACCESO"));
            assert!(!read("casa").contains(".claude"));
            assert_eq!(f.leftovers(), 0);
        }
    }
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
    let agy = &f.tools.antigravity;
    fs::write(&agy.path, "").unwrap();
    assert!(problem(Backend::Antigravity).unwrap().contains("no está instalado"));
    let now = available_with(&f.tools).await;
    let agy = now.iter().find(|i| i.backend == Backend::Antigravity).unwrap();
    let problem = said(agy.problem.clone().unwrap().into());
    assert!(problem.contains("inicia sesión en") && problem.ends_with(" login agy`"));

    let opencode = &f.tools.opencode;
    fs::write(&opencode.path, "").unwrap();
    for (account, ready) in [
        (r#"{"openai":{"type":"oauth","access":"x","refresh":"x","expires":0}}"#, false),
        (r#"{"openai":{"type":"api","key":"x"}}"#, true),
    ] {
        fs::write(&f.tools.opencode_keys, account).unwrap();
        let now = available_with(&f.tools).await;
        let info = now.iter().find(|i| i.backend == Backend::Opencode).unwrap();
        assert_eq!((info.problem.is_none(), info.session_problem.is_none()), (true, ready));
    }
}

#[tokio::test]
async fn an_expired_session_is_not_ready() {
    let state = async |script: &str| {
        let f = Fixture::agent(script).await;
        let all = available_with(&f.tools).await;
        let info = all.into_iter().find(|i| i.backend == Backend::Claude).unwrap();
        assert_eq!(info.problem.is_some(), info.session_problem.is_some());
        assert_eq!(f.leftovers(), 0);
        info.problem.map(|p| p.needs_sign_in())
    };
    let asked = r#"[ "$*" = "auth status --json" ] || exit 3"#;
    let expired = format!("{asked}\necho '{{ \"loggedIn\": false }}'; exit 1");
    assert_eq!(state(&expired).await, Some(true));
    assert_eq!(state(&format!("{asked}\necho '{{ \"loggedIn\": true }}'")).await, None);
    assert_eq!(state("echo sin red >&2; exit 1").await, None);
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
    let run = session::run_with(&f.tools, request.clone(), inputs, events, cancel.clone());
    let talk = async {
        let mut texts = vec![];
        for message in
            [Input::Message("uno".into()), Input::Message("dos".into()), Input::Interrupt]
        {
            if texts.len() == 1 {
                fs::create_dir(f.own("adjuntos/1")).unwrap();
                fs::write(f.own("adjuntos/1/nota"), "uno\n").unwrap();
            }
            input.send(message).await.unwrap();
            let Some(SessionEvent::Text(text)) = heard.recv().await else { panic!() };
            texts.push(text);
            let Some(SessionEvent::TurnEnded { error, .. }) = heard.recv().await else { panic!() };
            assert_eq!(error.is_some(), texts.len() == 3);
        }
        let pid = texts[0].strip_prefix("1-").unwrap();
        assert_eq!(texts[1..], [format!("2-{pid}"), format!("2-{pid}")]);
        drop(input);
    };
    let (result, ()) = tokio::join!(run, talk);
    result.unwrap();
    assert_eq!(fs::read_to_string(f.request.worktree.join("turnos")).unwrap(), "1\n2\n");
    assert_eq!(fs::read_to_string(f.request.worktree.join("leido")).unwrap(), "uno\nuno\n");
    assert_eq!(fs::read_to_string(f.own("adjuntos/1/nota")).unwrap(), "uno\n");
    assert!(!f.own("adjuntos/2").exists());

    let (_input, inputs) = mpsc::channel(8);
    let (events, _heard) = mpsc::channel(8);
    let run = session::run_with(&f.tools, request, inputs, events, cancel.clone());
    let stop = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(run, stop);
    result.unwrap();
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
#[ignore = "necesita Claude Code instalado"]
async fn the_real_claude_uses_its_own_folder() {
    let mut f = Fixture::agent("").await;
    let real = Tools::detect().unwrap().claude;
    fs::remove_file(f.account("claude/.claude/.credentials.json")).unwrap();
    let mut status = accounts::login(&f.tools, Backend::Claude, &[]).unwrap();
    let env: Vec<_> = status.get_envs().map(|(k, v)| (k.to_owned(), v.map(Into::into))).collect();
    status = std::process::Command::new(&real.path);
    for (key, value) in env {
        let value: Option<std::ffi::OsString> = value;
        match value {
            Some(value) => status.env(key, value),
            None => status.env_remove(key),
        };
    }
    let output = status.args(["auth", "status"]).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(text.contains(r#""loggedIn": false"#), "usa otra cuenta: {text}");
    assert!(text.contains(f.account("claude/.claude").to_str().unwrap()), "{text}");
    f.tools.claude = real;
    assert!(f.run().await.0.unwrap_err().contains("inicia sesión en"));
}

#[tokio::test]
async fn an_agent_in_the_users_folder_commits_but_cannot_rig_git() {
    let f = Fixture::agent(
        r#"read -r line
{
  echo nuevo > nuevo.txt && git add nuevo.txt && git commit -qm agente && echo commit
  git worktree add -q -b aparte "$(cat arboles)/aparte" && echo worktree
  for file in config config.worktree commondir hooks/pre-commit; do
    echo x > .git/$file || echo "no $file"
    rm -f .git/$file; mv .git/$file .git/otro
  done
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
        let mut git = std::process::Command::new("git");
        let out = git.arg("-C").arg(&repo).args(args).output().unwrap();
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
    let expected = "commit\nworktree\nno config\nno config.worktree\nno commondir\n\
                    no hooks/pre-commit\nno mover\nno hooks\nno worktrees\nno ajeno\n";
    assert_eq!(done, expected);
    assert_eq!(git(&["log", "-1", "--format=%an %s"]), "Ada agente");
    assert!(trees.join("aparte/nuevo.txt").exists() && !base.join("fuera").exists());
    assert_eq!(fs::read(repo.join(".git/config")).unwrap(), config);
    assert_eq!(
        std::path::PathBuf::from(git(&["rev-parse", "--git-common-dir"])),
        repo.join(".git")
    );

    let seen = Repo::look(&repo).await.unwrap();
    assert_eq!((seen.branch.as_str(), seen.diff.files), ("main", 3));
    assert_eq!(git(&["rev-parse", "HEAD"]), seen.base);
    assert!(git(&["status", "--short"]).contains("?? resultado"), "no toca el índice");

    let open = async |branch, free| Repo::checkout(&repo, branch, free).await;
    assert_eq!(open(None, true).await.unwrap().branch, "main");
    assert_eq!(open(Some("ajeno"), true).await.unwrap().path, other);
    git(&["branch", "libre"]);
    assert!(open(Some("libre"), false).await.is_err());
    assert_eq!(open(Some("libre"), true).await.unwrap().path, repo);
    assert_eq!(git(&["branch", "--show-current"]), "libre");
}

fn task(f: &Fixture, command: &str, port: Option<u16>) -> TaskRequest {
    TaskRequest {
        name: format!("{}-tarea", f.request.name),
        command: command.into(),
        repo: f.request.repo.clone(),
        worktree: f.request.worktree.clone(),
        trees: None,
        port,
        limits: f.request.limits,
    }
}

async fn follow(mut output: mpsc::Receiver<Output>) -> Vec<String> {
    let mut lines = vec![];
    while let Some(output) = output.recv().await {
        lines.extend(output.lines);
    }
    lines
}

#[tokio::test]
async fn a_started_project_is_reached_at_its_port_and_leaves_nothing_behind() {
    let mark = format!("70006.{}", std::process::id());
    let f = Fixture::command("").await;
    let free = |_| TcpListener::bind("127.0.0.1:0").unwrap();
    let ports = [0, 1].map(free).map(|own| own.local_addr().unwrap().port());
    let serve = |address: &str| {
        let server = format!("python3 -u -m http.server --bind {address} $PORT");
        format!("{}; {server}", stubborn(&mark).replace(&format!("; sleep {mark}"), ""))
    };
    let (own, all) = (serve("127.0.0.1"), serve("0.0.0.0"));
    let mut second = task(&f, &all, Some(ports[1]));
    second.name.push_str("-dos");
    let cancel = CancellationToken::new();
    let (tx, first_output) = mpsc::channel(4);
    let (other_tx, second_output) = mpsc::channel(4);
    let answers = |port: u16| {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else { return false };
        stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let _ = stream.write_all(b"GET / HTTP/1.0\r\n\r\n");
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer.contains("200 OK")
    };
    let check = async {
        for port in ports {
            wait_for("respuesta", || answers(port)).await;
        }
        assert!(alive(&mark) >= 4);
        cancel.cancel();
    };
    let (one, two, lines, _, ()) = tokio::join!(
        run_task(&f.tools, task(&f, &own, Some(ports[0])), tx, cancel.clone()),
        run_task(&f.tools, second, other_tx, cancel.clone()),
        follow(first_output),
        follow(second_output),
        check,
    );
    assert_eq!(
        (said(one.unwrap_err()), said(two.unwrap_err())),
        ("cancelado".into(), "cancelado".into())
    );
    assert!(lines.iter().any(|line| line == "listo"), "{lines:?}");
    assert_eq!(alive(&mark), 0);
    assert!(ports.iter().all(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok()));
}

#[tokio::test]
async fn what_was_written_just_before_the_end_is_not_lost() {
    let mut f = Fixture::command("").await;
    f.request.limits.timeout_secs = 3;
    let script = "n=0; while :; do n=$((n+1)); echo $n; echo $n >> escrito; sleep .01; done";
    let written = f.request.worktree.join("escrito");
    for stopped in [true, false] {
        let _ = fs::remove_file(&written);
        let (tx, output) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let stop = async {
            if stopped {
                wait_for("escritura", || written.exists()).await;
                cancel.cancel();
            }
        };
        let run = run_task(&f.tools, task(&f, script, None), tx, cancel.clone());
        let (result, lines, ()) = tokio::join!(run, follow(output), stop);
        assert!(result.is_err());
        let written = fs::read_to_string(&written).unwrap().lines().count();
        assert!(lines.len() >= written, "{stopped}: {} de {written}", lines.len());
        let whole = lines.iter().enumerate().all(|(ix, line)| *line == (ix + 1).to_string());
        assert!(whole, "{lines:?}");
    }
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
    assert_eq!(lines, ["1", "[]"], "no ve las claves de la persona");
    assert!(f.request.worktree.join("creado").exists());
}
