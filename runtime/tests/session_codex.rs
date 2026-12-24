//! Sesiones de Codex en el sandbox real. Codex se sustituye por un script que guarda y pide la
//! conversación como él.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Backend, Engine};
use stardust_runtime::{
    Tools, accounts,
    git::Repo,
    run::Limits,
    session::{self, Input, SessionEvent, SessionRequest},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ID: &str = "01a2a8c7-4e23-78a2-bd5a-ecf84b007387";

/// Apunta sus argumentos y lo que recibe. Contesta con cuántos mensajes tiene la conversación.
const CODEX: &str = r#"#!/bin/sh
echo "$*" >> args
grep -q ACCESO ~/.codex/auth.json || exit 9
hilo=~/.codex/sessions/2026/rollout-ID.jsonl
case "$*" in
  *--ephemeral*) exit 8;;
  *" resume ID -") [ -s $hilo ] || {
    echo 'Error: thread/resume: thread/resume failed: no rollout found for thread id ID (code -32600)' >&2
    exit 1
  };;
  *resume*) exit 7;;
esac
mkdir -p ~/.codex/sessions/2026
texto=$(cat)
echo "$texto" >> entrada
echo mensaje >> $hilo
echo '{"type":"thread.started","thread_id":"ID"}'
echo '{"type":"turn.started"}'
case "$texto" in
  *cuelga*)
    echo '{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"sleep"}}'
    setsid sleep MARCA & sleep MARCA;;
  *muere*) kill -9 $$;;
  *limite*)
    echo '{"type":"turn.failed","error":{"message":"You’ve hit your usage limit."}}'
    exit 1;;
esac
echo "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_1\",\"type\":\"agent_message\",\"text\":\"van $(grep -c mensaje $hilo)\"}}"
echo '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'
"#;

struct Fixture {
    _dir: TempDir,
    base: PathBuf,
    tools: Tools,
    request: SessionRequest,
    mark: String,
}

impl Fixture {
    /// `mark` es una duración de `sleep` única, visible desde fuera del sandbox.
    async fn new(mark: &str) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        fs::create_dir(&repo).unwrap();
        let commit = "-c user.name=x -c user.email=x -c commit.gpgSign=false commit -q \
                      --allow-empty -m x";
        for args in ["init -q -b main", commit] {
            let mut git = Command::new("git");
            assert!(git.args(args.split(' ')).current_dir(&repo).status().unwrap().success());
        }
        let git = Repo::open(&repo, "main").await.unwrap();
        let head = git.head_of("main").await.unwrap();
        let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
        let mut tools = Tools::detect().unwrap();
        for folder in ["run", "home"] {
            fs::create_dir(base.join(folder)).unwrap();
        }
        tools.runtime_dir = base.join("run");
        tools.home = base.join("home");
        // Ni el Codex ni las credenciales reales intervienen en las pruebas.
        tools.codex.path = base.join("codex-falso");
        tools.accounts = base.join("cuentas");
        fs::write(&tools.codex.path, CODEX.replace("ID", ID).replace("MARCA", mark)).unwrap();
        fs::set_permissions(&tools.codex.path, fs::Permissions::from_mode(0o755)).unwrap();
        accounts::login(&tools, Backend::Codex, &[]).unwrap();
        fs::write(tools.accounts.join("codex/auth.json"), "ACCESO").unwrap();
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = SessionRequest {
            name: format!("test-codex-{}", id.trim_start_matches('.')),
            engine: Engine { backend: Backend::Codex, model: Some("un-modelo".into()) },
            repo,
            worktree,
            state: base.join("estado"),
            resume: None,
            history: String::new(),
            limits: Limits {
                memory_mb: 300,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
        };
        Self { _dir: dir, base, tools, request, mark: mark.into() }
    }

    /// Envía los mensajes de uno en uno, cada uno al acabar el turno del anterior. A los que
    /// cuelgan los interrumpe en cuanto empiezan un paso.
    async fn talk(&self, resume: Option<&str>, history: &str, messages: &[&str]) -> Vec<String> {
        let request = SessionRequest {
            resume: resume.map(Into::into),
            history: history.into(),
            ..self.request.clone()
        };
        let (input, inputs) = mpsc::channel(8);
        let (events, mut heard) = mpsc::channel(64);
        let run = session::run_with(&self.tools, request, inputs, events, CancellationToken::new());
        let talk = async {
            let mut said = vec![];
            for message in messages {
                input.send(Input::Message((*message).into())).await.unwrap();
                loop {
                    let event = heard.recv().await.expect("la sesión sigue");
                    if matches!(event, SessionEvent::Step { .. }) {
                        input.send(Input::Interrupt).await.unwrap();
                    }
                    said.push(show(&event));
                    if matches!(event, SessionEvent::TurnEnded { .. }) {
                        break;
                    }
                }
            }
            drop(input);
            said
        };
        let (result, said) = tokio::join!(run, talk);
        result.unwrap();
        assert_eq!(alive(&self.mark), 0);
        said
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.request.worktree.join(name)).unwrap()
    }

    /// Lo conservado son solo las conversaciones, sin credenciales, y nada queda fuera.
    fn check_kept(&self) {
        let mut files = vec![];
        list(&self.request.state, &mut files);
        let thread = format!(".codex/sessions/2026/rollout-{ID}.jsonl");
        assert_eq!(files, [self.request.state.join(thread)]);
        assert!(!fs::read_to_string(&files[0]).unwrap().contains("ACCESO"));
        assert_eq!(fs::read_dir(self.base.join("home")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(self.base.join("run/stardust-sandbox")).unwrap().count(), 0);
    }
}

fn list(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { list(&path, files) } else { files.push(path) }
    }
}

fn show(event: &SessionEvent) -> String {
    match event {
        SessionEvent::Started { id } => format!("id {id}"),
        SessionEvent::Relayed => "relevo".into(),
        SessionEvent::Text(text) => text.trim().into(),
        SessionEvent::Step { tool, .. } => format!("+{tool}"),
        SessionEvent::TurnEnded { error: None, cost_usd } => format!("fin {cost_usd}"),
        SessionEvent::TurnEnded { error: Some(error), .. } => format!("mal: {error}"),
        other => format!("{other:?}"),
    }
}

/// Procesos del equipo cuya orden contiene `mark`.
fn alive(mark: &str) -> usize {
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
        .filter(|cmd| String::from_utf8_lossy(cmd).contains(mark))
        .count()
}

#[tokio::test]
async fn each_message_continues_the_conversation() {
    let f = Fixture::new("7301.41").await;
    let started = format!("id {ID}");
    let said = f.talk(None, "", &["uno", "dos", "cuelga", "limite", "tres"]).await;
    assert_eq!(said[..4], [&started, "van 1", "fin 0", "van 2"]);
    assert_eq!(said[4..7], ["fin 0", "+Bash", "mal: turno interrumpido"]);
    // El límite de uso no hace olvidar la conversación.
    assert_eq!(said[7..], ["mal: You’ve hit your usage limit.", "van 5", "fin 0"]);
    let args = f.read("args");
    let args: Vec<_> = args.lines().collect();
    assert!(args[0].ends_with("--model=un-modelo -") && !args[0].contains("resume"), "{args:?}");
    assert!(args[1..].iter().all(|a| a.ends_with(&format!("resume {ID} -"))), "{args:?}");
    // Dónde trabaja solo se le explica al empezar.
    assert_eq!(f.read("entrada").matches("worktree aislado").count(), 1);
    f.check_kept();
}

#[tokio::test]
async fn a_dead_agent_or_daemon_is_resumed() {
    let f = Fixture::new("7302.41").await;
    let said = f.talk(None, "", &["muere", "dos"]).await;
    assert!(said[1].starts_with("mal: Codex terminó"), "{said:?}");
    assert_eq!(said[2..], ["van 2", "fin 0"]);

    // El daemon desaparece a mitad de turno: nadie espera ya a la sesión.
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(64);
    let request = SessionRequest { resume: Some(ID.into()), ..f.request.clone() };
    input.send(Input::Message("cuelga".into())).await.unwrap();
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    tokio::select! {
        result = run => panic!("{result:?}"),
        event = heard.recv() => assert_eq!(show(&event.unwrap()), "+Bash"),
    }
    let start = Instant::now();
    while alive(&f.mark) > 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "quedan procesos");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // La unidad del muerto puede tardar algo más en desaparecer: la siguiente usa otro nombre.
    let mut f = f;
    f.request.name.push_str("-b");
    assert_eq!(f.talk(Some(ID), "lo de antes", &["cuatro"]).await, ["van 4", "fin 0"]);
    assert!(!f.read("entrada").contains("lo de antes"));
    f.check_kept();
}

#[tokio::test]
async fn a_lost_conversation_is_relayed() {
    let f = Fixture::new("7303.41").await;
    let said = f.talk(Some(ID), "Persona: lo de antes\n\n", &["sigue", "y más"]).await;
    assert_eq!(said, ["relevo", &format!("id {ID}"), "van 1", "fin 0", "van 2", "fin 0"]);
    let heard = f.read("entrada");
    assert_eq!(heard.matches("lo de antes").count(), 1);
    assert!(heard.starts_with("Trabajas en un worktree aislado") && heard.contains("sigue"));
    f.check_kept();
}
