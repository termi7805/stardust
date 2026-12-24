//! Sesiones de OpenCode en el sandbox real. OpenCode se sustituye por un script.

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

use stardust_core::{Backend, Engine};
use stardust_runtime::{
    Tools,
    git::Repo,
    run::Limits,
    session::{self, Input, SessionEvent, SessionRequest},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Guarda un turno por línea en su «base de datos», cuya primera línea es el identificador, y
/// responde con lo que hay en ella. Como el de verdad, si no la encuentra empieza otra.
const AGENT: &str = r#"#!/bin/sh
db=$HOME/.local/share/opencode/$OPENCODE_DB
message=$(cat)
printf '%s\n' "$*" >> args
cat ~/.config/opencode/opencode.json >> claves; echo >> claves
if (echo x > ~/.config/opencode/opencode.json) 2>/dev/null; then echo escribible >> claves; fi
ls -A ~/.local/share/opencode >> carpeta
if grep -qs dañada "$db"; then
  echo 'SQLiteError: file is not a database' >&2
  echo '{"type":"error","sessionID":"","error":{"message":"Standalone server exited before reporting readiness"}}'
  exit 1
fi
case "$*" in *--continue*) ;; *) rm -f "$db";; esac
[ -e "$db" ] || echo "ses_$$$(date +%N)" > "$db"
id=$(head -n 1 "$db")
echo "{\"type\":\"step_start\",\"sessionID\":\"$id\",\"part\":{}}"
# En un relevo, antes va lo hablado.
last=$(printf '%s\n' "$message" | tail -n 1)
echo "$last" >> "$db"
paid="{\"type\":\"step_finish\",\"sessionID\":\"$id\",\"part\":{\"cost\":0.5}}"
tool="{\"type\":\"tool_use\",\"sessionID\":\"$id\",\"part\":{\"partID\":\"p\",\"tool\":\"shell\",\"state\":{\"status\":\"completed\",\"input\":{\"command\":\"ls\"}}}}"
case "$last" in
  *muere*) echo "$paid"; kill -9 $$;;
  *lento*) echo "$paid"; echo "$tool"; setsid sleep MARCA & sleep MARCA;;
  *limite*) echo "{\"type\":\"error\",\"sessionID\":\"$id\",\"error\":{\"message\":\"rate limit\",\"status\":429}}"; exit 1;;
esac
text=$(tail -n +2 "$db" | tr '\n' ',')
echo "{\"type\":\"text\",\"sessionID\":\"$id\",\"part\":{\"text\":\"$text\"}}"
echo "$paid"
"#;

fn alive(mark: &str) -> usize {
    let commands = fs::read_dir("/proc").unwrap();
    commands
        .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
        .filter(|cmd| String::from_utf8_lossy(cmd).contains(mark))
        .count()
}

fn contains(folder: &Path, secret: &str) -> bool {
    fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).any(|path| {
        if path.is_dir() {
            contains(&path, secret)
        } else {
            String::from_utf8_lossy(&fs::read(path).unwrap()).contains(secret)
        }
    })
}

struct Talk {
    input: mpsc::Sender<Input>,
    heard: mpsc::Receiver<SessionEvent>,
}

impl Talk {
    async fn hear(&mut self) -> SessionEvent {
        let heard = tokio::time::timeout(Duration::from_secs(20), self.heard.recv()).await;
        heard.expect("no contesta").expect("ha terminado")
    }

    /// Lo que se oye hasta el final del turno, que va el último.
    async fn say(&mut self, text: &str) -> Vec<SessionEvent> {
        self.input.send(Input::Message(text.into())).await.unwrap();
        self.rest().await
    }

    async fn rest(&mut self) -> Vec<SessionEvent> {
        let mut events = vec![];
        loop {
            events.push(self.hear().await);
            if matches!(events.last(), Some(SessionEvent::TurnEnded { .. })) {
                return events;
            }
        }
    }
}

fn started(events: &[SessionEvent]) -> Option<&str> {
    events.iter().find_map(|event| match event {
        SessionEvent::Started { id } => Some(id.as_str()),
        _ => None,
    })
}

fn answer(text: &str) -> SessionEvent {
    SessionEvent::Text(format!("\n\n{text}"))
}

fn ended(event: Option<&SessionEvent>) -> (f64, &str) {
    match event {
        Some(SessionEvent::TurnEnded { cost_usd, error }) => {
            (*cost_usd, error.as_deref().unwrap_or_default())
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn each_message_continues_the_saved_conversation() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = dir.path().canonicalize().unwrap();
    let repo = base.join("repo");
    fs::create_dir(&repo).unwrap();
    let identity = ["-c", "user.name=x", "-c", "user.email=x", "-c", "commit.gpgSign=false"];
    for args in [
        vec!["init", "-q", "-b", "main"],
        [&identity[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat(),
    ] {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    }
    let git = Repo::open(&repo, "main").await.unwrap();
    let head = git.head_of("main").await.unwrap();
    let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;

    let mark = format!("98{}", std::process::id());
    let mut tools = Tools::detect().unwrap();
    tools.opencode.path = base.join("opencode-falso");
    tools.opencode.session = base.join("auth.json");
    tools.runtime_dir = base.join("run");
    fs::create_dir(&tools.runtime_dir).unwrap();
    fs::write(&tools.opencode.path, AGENT.replace("MARCA", &mark)).unwrap();
    fs::set_permissions(&tools.opencode.path, fs::Permissions::from_mode(0o755)).unwrap();
    let key = |key: &str| {
        let auth = format!(r#"{{"a":{{"type":"api","key":"{key}"}}}}"#);
        fs::write(&tools.opencode.session, auth).unwrap();
    };
    key("CLAVE-1");

    let name = base.file_name().unwrap().to_str().unwrap().to_lowercase();
    let state = base.join("estado");
    let saved = state.join(".local/share/opencode/stardust/opencode.db");
    let mut request = SessionRequest {
        name: format!("test-{}", name.trim_start_matches('.')),
        engine: Engine { backend: Backend::Opencode, model: Some("a/modelo".into()) },
        repo,
        worktree: worktree.clone(),
        state: state.clone(),
        resume: None,
        history: String::new(),
        limits: Limits { memory_mb: 300, max_tasks: 64, timeout_secs: 30, max_log_bytes: 1 << 20 },
    };
    let open = |request: &SessionRequest| {
        let (input, inputs) = mpsc::channel(8);
        let (events, heard) = mpsc::channel(64);
        let (tools, request) = (tools.clone(), request.clone());
        let run = async move {
            session::run_with(&tools, request, inputs, events, CancellationToken::new()).await
        };
        (run, Talk { input, heard })
    };

    let (run, mut talk) = open(&request);
    let talking = async {
        let first = talk.say("uno").await;
        let id = started(&first).unwrap().to_owned();
        assert_eq!(first[1..], [answer("uno,"), first.last().unwrap().clone()]);
        assert_eq!(ended(first.last()), (0.5, ""));

        // La clave renovada sustituye a la anterior.
        key("CLAVE-2");
        let second = talk.say("dos").await;
        assert_eq!((started(&second), &second[0]), (None, &answer("uno,dos,")));
        assert_eq!(ended(second.last()), (1., ""));

        // Muere a mitad: el siguiente mensaje continúa la misma conversación.
        let killed = talk.say("muere").await;
        assert_eq!(ended(killed.last()).0, 1.5);
        assert!(!ended(killed.last()).1.is_empty());
        assert_eq!(talk.say("tres").await[0], answer("uno,dos,muere,tres,"));

        // Un límite de uso no es una conversación perdida.
        let limited = talk.say("limite").await;
        assert_eq!(ended(limited.last()).1, "rate limit (429)");
        assert_eq!(limited.len(), 1);

        talk.input.send(Input::Message("lento".into())).await.unwrap();
        assert!(matches!(talk.hear().await, SessionEvent::Step { .. }));
        assert!(alive(&mark) > 0);
        talk.input.send(Input::Interrupt).await.unwrap();
        let interrupted = talk.rest().await;
        assert_eq!(ended(interrupted.last()), (2.5, "turno interrumpido"));
        assert_eq!(alive(&mark), 0);
        assert_eq!(talk.say("fin").await[0], answer("uno,dos,muere,tres,limite,lento,fin,"));
        drop(talk);
        id
    };
    let (result, id) = tokio::join!(run, talking);
    result.unwrap();
    assert!(!contains(&state, "CLAVE"));
    let read = |name: &str| fs::read_to_string(worktree.join(name)).unwrap();
    let keys = read("claves");
    assert!(keys.starts_with(r#"{"providers":{"a":{"settings":{"apiKey":"CLAVE-1"}}}}"#));
    assert_eq!((keys.matches("CLAVE-1").count(), keys.contains("escribible")), (1, false));
    assert!(!read("carpeta").contains("auth.json"));
    assert!(!read("args").contains("--archived"));

    // Otro daemon continúa la conversación.
    request.resume = Some(id.clone());
    request.history = "Persona: uno\n".into();
    let (run, mut talk) = open(&request);
    let talking = async {
        assert!(
            matches!(&talk.say("sigo").await[0], SessionEvent::Text(t) if t.contains("fin,sigo,"))
        );

        // Sin conversación, o con ella dañada, otro agente recibe lo hablado.
        fs::remove_file(&saved).unwrap();
        let relayed = talk.say("perdida").await;
        assert_eq!(relayed[0], SessionEvent::Relayed);
        let new = started(&relayed).unwrap().to_owned();
        assert_ne!(new, id);
        assert_eq!(relayed[2], answer("perdida,"));
        fs::write(&saved, "dañada").unwrap();
        let relayed = talk.say("rota").await;
        assert_eq!((&relayed[0], &relayed[2]), (&SessionEvent::Relayed, &answer("rota,")));
        assert!(![&id, &new].contains(&&started(&relayed).unwrap().to_owned()));
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
    assert_eq!(alive(&mark), 0);
    assert!(!contains(&state, "CLAVE"));
}
