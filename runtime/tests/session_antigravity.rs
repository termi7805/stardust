//! Sesiones de Antigravity en el sandbox real. `agy` se sustituye por un script que guarda las
//! conversaciones donde él; la última prueba usa el de verdad contra una API simulada.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Backend, Engine};
use stardust_runtime::{
    Program, Tools,
    git::Repo,
    run::Limits,
    session::{self, Input, SessionEvent, SessionRequest},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "TOKEN-INVENTADO";

/// Contesta con el PID, los mensajes guardados y si ha recibido lo hablado.
const AGENT: &str = r#"
kept=$HOME/.gemini/antigravity-cli/conversations
id=
for arg; do case "$arg" in --conversation=*) id=${arg#*=};; esac; done
fail() {
  echo "error: $1" >&2
  printf '%s\n' "{\"event\":\"result\",\"result\":{\"status\":\"ERROR\",\"error\":\"$2\"}}"
  exit 1
}
[ -e limite ] && fail "Error 429, Message: quota" "Error 429, Message: quota"
if [ -n "$id" ] && [ ! -e "$kept/$id.db" ]; then
  fail "conversation \"$id\" not found" "conversation \\\"$id\\\" not found"
fi
[ -n "$id" ] && old=1
id=${id:-conv-$(date +%s%N)}
printf '%s\n' "{\"event\":\"init\",\"conversation_id\":\"$id\",\"init\":{\"model\":\"m\"}}"
n=0
while read -r line; do
  printf '%s\n' "$line" >> "$kept/$id.db"
  n=$((n+1))
  step="\"conversation_id\":\"$id\",\"step_index\":$n"
  echo "{\"event\":\"step_update\",\"step_update\":{$step,\"state\":\"DONE\",\"step_type\":\"user_input\"}}"
  [ -n "$old" ] && [ -e parado ] && { rm parado; sleep 1000; }
  relay=no; case "$line" in *"<conversacion>"*) relay=si;; esac
  text="$$ $(wc -l < "$kept/$id.db") $relay"
  echo "{\"event\":\"step_update\",\"step_update\":{$step,\"state\":\"ACTIVE\",\"step_type\":\"agent_response\",\"text_delta\":\"$text\"}}"
  case "$line" in *MUERE*) kill -9 $$;; *ESPERA*) [ $relay = no ] && sleep 1000;; esac
  echo '{"event":"result","result":{"status":"SUCCESS"}}'
done"#;

struct Fixture {
    _dir: TempDir,
    tools: Tools,
    request: SessionRequest,
}

impl Fixture {
    async fn new(script: &str) -> Self {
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
        // Ni el programa ni las credenciales reales intervienen.
        let fake = |name: &str| Program { path: base.join(name), session: base.join("sesion") };
        tools.claude = fake("claude");
        tools.codex = fake("codex");
        tools.opencode = fake("opencode");
        tools.antigravity = fake("agy");
        tools.runtime_dir = base.join("run");
        fs::create_dir(&tools.runtime_dir).unwrap();
        fs::write(&tools.antigravity.path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&tools.antigravity.path, fs::Permissions::from_mode(0o755)).unwrap();
        let token = format!(
            r#"{{"token":{{"access_token":"{TOKEN}","token_type":"Bearer",
                "refresh_token":"RENOVAR","expiry":"2999-01-01T00:00:00Z"}},
                "auth_method":"consumer"}}"#
        );
        fs::write(&tools.antigravity.session, token).unwrap();
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = SessionRequest {
            name: format!("test-agy-{}", id.trim_start_matches('.')),
            engine: Engine { backend: Backend::Antigravity, model: None },
            repo,
            worktree,
            state: base.join("guardado"),
            resume: None,
            history: String::new(),
            limits: Limits {
                memory_mb: 300,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
        };
        Self { _dir: dir, tools, request }
    }

    fn kept(&self) -> PathBuf {
        self.request.state.join(".gemini/antigravity-cli/conversations")
    }

    /// Lo guardado no lleva credenciales y no queda ningún proceso.
    fn assert_clean(&self) {
        for entry in fs::read_dir(self.kept()).unwrap() {
            let content = fs::read(entry.unwrap().path()).unwrap();
            let content = String::from_utf8_lossy(&content);
            for secret in [TOKEN, "RENOVAR", "clave-inventada"] {
                assert!(!content.contains(secret), "{secret}");
            }
        }
        let alive = fs::read_dir("/proc").unwrap().flatten().any(|p| {
            let cwd = fs::read_link(p.path().join("cwd"));
            cwd.is_ok_and(|cwd| cwd.starts_with(&self.request.worktree))
        });
        assert!(!alive, "queda algún proceso");
    }
}

struct Chat {
    input: mpsc::Sender<Input>,
    heard: mpsc::Receiver<SessionEvent>,
    id: Option<String>,
    relayed: bool,
}

impl Chat {
    async fn say(&mut self, text: &str) {
        self.input.send(Input::Message(text.into())).await.unwrap();
    }

    /// Espera texto o el fin del turno. Vacío si el agente ha terminado.
    async fn next(&mut self) -> Option<Result<String, Option<String>>> {
        loop {
            match self.heard.recv().await? {
                SessionEvent::Started { id } => self.id = Some(id),
                SessionEvent::Relayed => self.relayed = true,
                SessionEvent::Text(text) if !text.trim().is_empty() => return Some(Ok(text)),
                SessionEvent::TurnEnded { error, .. } => return Some(Err(error)),
                _ => {}
            }
        }
    }

    async fn text(&mut self) -> String {
        self.next().await.unwrap().unwrap()
    }

    /// Un turno entero, que acaba bien.
    async fn turn(&mut self, text: &str) -> String {
        self.say(text).await;
        let mut answer = String::new();
        loop {
            match self.next().await.unwrap() {
                Ok(text) => answer.push_str(&text),
                Err(error) => {
                    assert_eq!(error, None);
                    return answer;
                }
            }
        }
    }

    async fn interrupt(&mut self) {
        self.input.send(Input::Interrupt).await.unwrap();
        assert!(matches!(self.next().await, Some(Err(Some(_)))));
    }
}

/// Habla con un agente hasta que acabe `talk`.
async fn with<T>(
    f: &Fixture,
    request: SessionRequest,
    talk: impl AsyncFnOnce(&mut Chat) -> T,
) -> (Result<(), String>, T) {
    let (input, inputs) = mpsc::channel(8);
    let (events, heard) = mpsc::channel(8);
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let talk = async {
        let mut chat = Chat { input, heard, id: None, relayed: false };
        talk(&mut chat).await
    };
    let (result, value) = tokio::join!(run, talk);
    f.assert_clean();
    (result.map_err(|e| format!("{e:#}")), value)
}

#[tokio::test]
async fn a_dead_agent_continues_its_conversation() {
    let f = Fixture::new(AGENT).await;
    let (result, id) = with(&f, f.request.clone(), async |chat| {
        let first = chat.turn("uno").await;
        let second = chat.turn("dos").await;
        assert!(first.ends_with(" 1 no"), "{first}");
        assert_eq!(first.replace(" 1 ", " 2 "), second, "el mismo proceso");
        chat.say("MUERE").await;
        assert!(chat.text().await.ends_with(" 3 no"));
        assert_eq!(chat.next().await, None);
        chat.id.take().unwrap()
    })
    .await;
    assert!(result.unwrap_err().contains("Antigravity"));

    let request = SessionRequest {
        resume: Some(id),
        history: "Persona: uno\n\n".into(),
        ..f.request.clone()
    };
    let (result, ()) = with(&f, request.clone(), async |chat| {
        assert!(chat.turn("cuatro").await.ends_with(" 4 no"));
        assert!(!chat.relayed && chat.id.is_none());
    })
    .await;
    result.unwrap();

    // Un límite de uso no es motivo para olvidarla.
    fs::write(request.worktree.join("limite"), "").unwrap();
    let (result, ()) = with(&f, request.clone(), async |chat| {
        chat.say("cinco").await;
        let Some(Err(Some(error))) = chat.next().await else { panic!() };
        assert!(error.contains("429") && !chat.relayed);
        assert_eq!(chat.next().await, None);
    })
    .await;
    assert!(result.is_err());
    fs::remove_file(request.worktree.join("limite")).unwrap();

    // Sin lo guardado, otro agente recibe lo hablado.
    fs::remove_dir_all(f.kept()).unwrap();
    let (result, ()) = with(&f, request.clone(), async |chat| {
        let answer = chat.turn("seis").await;
        assert!(answer.ends_with(" 1 si"), "{answer}");
        assert!(chat.relayed && chat.id.is_some() && chat.id != request.resume);
    })
    .await;
    result.unwrap();
}

#[tokio::test]
async fn interrupting_kills_it_and_the_next_message_resumes() {
    let f = Fixture::new(AGENT).await;
    let (result, ()) = with(&f, f.request.clone(), async |chat| {
        chat.say("ESPERA").await;
        let first = chat.text().await;
        chat.interrupt().await;
        f.assert_clean();
        let second = chat.turn("dos").await;
        assert!(first.ends_with(" 1 no") && second.ends_with(" 2 no"), "{first} {second}");
        assert!(!chat.relayed);

        // Si entre medias se pierde, el relevo conoce también lo hablado con estos agentes.
        chat.say("ESPERA").await;
        chat.text().await;
        chat.interrupt().await;
        fs::remove_dir_all(f.kept()).unwrap();
        assert!(chat.turn("tres").await.ends_with(" 1 si"));
        assert!(chat.relayed);
        let kept = fs::read_dir(f.kept()).unwrap().next().unwrap().unwrap();
        let told = fs::read_to_string(kept.path()).unwrap();
        assert!(told.contains("Persona: dos") && told.contains("Agente: "), "{told}");
        assert_eq!(told.matches("tres").count(), 1, "{told}");
    })
    .await;
    result.unwrap();
}

#[tokio::test]
async fn getting_stuck_while_resuming_ends_in_a_relay() {
    let f = Fixture::new(AGENT).await;
    let (_, id) = with(&f, f.request.clone(), async |chat| {
        chat.turn("uno").await;
        chat.id.take()
    })
    .await;
    let stuck = f.request.worktree.join("parado");
    fs::write(&stuck, "").unwrap();
    let history = "Persona: uno\n\n".into();
    let request = SessionRequest { resume: id, history, ..f.request.clone() };
    let (result, ()) = with(&f, request, async |chat| {
        chat.say("dos").await;
        // Ha llegado `init`, que no basta como señal de vida.
        assert_eq!(chat.heard.recv().await, Some(SessionEvent::Model("m".into())));
        let started = Instant::now();
        while stuck.exists() {
            assert!(started.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5 * 60 + 1)).await;
        tokio::time::resume();
        assert!(chat.text().await.ends_with(" 1 si"));
        assert!(chat.relayed);
        assert_eq!(chat.next().await, Some(Err(None)));
    })
    .await;
    result.unwrap();
}

/// `agy` de verdad, con una clave inventada y sin más salida que la API simulada. Necesita python3.
#[tokio::test]
#[ignore = "necesita agy instalado"]
async fn the_real_program_resumes() {
    let real = Tools::detect().unwrap().antigravity.path.canonicalize().unwrap();
    let mock = include_str!("fixtures/sessions/antigravity/mock.py");
    // Los proxies apuntan a un puerto cerrado: nada sale a Internet.
    let script = format!(
        r#"cat > /tmp/mock.py <<'FIN'
{mock}
FIN
/usr/bin/python3 -I /tmp/mock.py >&2 &
sleep 1
export GEMINI_API_KEY=clave-inventada GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:8080
export HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 NO_PROXY=127.0.0.1
exec {} '--settings={{"modelProvider":"gemini"}}' "$@""#,
        real.display()
    );
    let f = Fixture::new(&script).await;
    let mut request = f.request.clone();
    request.limits.memory_mb = 1500;
    request.limits.max_tasks = 256;
    let (result, id) = with(&f, request.clone(), async |chat| {
        assert_eq!(chat.turn("PRIMERO").await.trim(), "PRIMERO");
        chat.say("SEGUNDO LENTO").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        chat.interrupt().await;
        assert_eq!(chat.turn("TERCERO").await.trim(), "PRIMERO+SEGUNDO+TERCERO");
        assert!(!chat.relayed);
        chat.id.take().unwrap()
    })
    .await;
    result.unwrap();

    request.resume = Some(id);
    let (result, ()) = with(&f, request.clone(), async |chat| {
        assert_eq!(chat.turn("CUARTO").await.trim(), "PRIMERO+SEGUNDO+TERCERO+CUARTO");
        assert!(!chat.relayed);
    })
    .await;
    result.unwrap();

    // Con lo guardado dañado, releva.
    for entry in fs::read_dir(f.kept()).unwrap() {
        fs::write(entry.unwrap().path(), "dañado").unwrap();
    }
    request.history = "Persona: PRIMERO\n\n".into();
    let (result, ()) = with(&f, request, async |chat| {
        assert_eq!(chat.turn("SEGUNDO").await.trim(), "PRIMERO+SEGUNDO");
        assert!(chat.relayed);
    })
    .await;
    result.unwrap();
}
