#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Attachment, Backend, Engine};
use stardust_runtime::{
    Program, Tools, accounts,
    git::Repo,
    run::{self, Job, Limits, Outcome, RunRequest},
    session::{self, Input, Message, SessionEvent, SessionRequest},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn said(error: anyhow::Error) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    stardust_runtime::problem::explain(&error)
}

const TOKEN: &str = "TOKEN-INVENTADO";

const AGENT: &str = r#"
kept=$HOME/.gemini/antigravity-cli/conversations
mkdir -p "$kept"
[ "$*" = "acp --dangerously-skip-permissions" ] || exit 3
say() { printf '%s\n' "{\"jsonrpc\":\"2.0\",$1}"; }
n=0
while read -r line; do
  n=$((n+1))
  case "$line" in
    *'"method":"initialize"'*) say "\"id\":$n,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"promptCapabilities\":{\"image\":true}}}";;
    *'"method":"session/new"'*)
      case "$line" in *"\"cwd\":\"$PWD\""*) ;; *) exit 4;; esac
      id=conv-$(date +%s%N)
      say "\"id\":$n,\"result\":{\"sessionId\":\"$id\",\"models\":{\"currentModelId\":\"m\"}}"
      say '"method":"session/update","params":{"update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Resume"}]}}';;
    *'"method":"session/resume"'*)
      old=1
      id=${line#*\"sessionId\":\"}
      id=${id%%\"*}
      if [ -e limite ]; then
        say "\"id\":$n,\"error\":{\"code\":1,\"message\":\"Error 429, Message: quota\"}"
      elif [ ! -e "$kept/$id.db" ]; then
        say "\"id\":$n,\"error\":{\"code\":-32603,\"message\":\"Failed to read session $id; retry\"}"
      else
        say "\"id\":$n,\"result\":{\"models\":{\"currentModelId\":\"m\"}}"
      fi;;
    *'"method":"session/set_config_option"'*)
      value=${line#*\"value\":\"}
      printf '%s\n' "${value%%\"*}" >> elegido
      say "\"id\":$n,\"result\":{}";;
    *'"method":"session/prompt"'*)
      printf '%s\n' "$line" >> "$kept/$id.db"
      [ -n "$old" ] && [ -e parado ] && { rm parado; sleep 1000; }
      relay=no; case "$line" in *"<conversation>"*) relay=si;; esac
      text="$$ $(wc -l < "$kept/$id.db") $relay"
      say "\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"messageId\":\"$n\",\"content\":{\"type\":\"text\",\"text\":\"$text\"}}}"
      case "$line" in *MUERE*) kill -9 $$;; *ESPERA*) [ $relay = no ] && sleep 1000;; esac
      say "\"id\":$n,\"result\":{\"stopReason\":\"end_turn\"}";;
  esac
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
        let fake = |name: &str| Program { path: base.join(name) };
        tools.claude = fake("claude");
        tools.codex = fake("codex");
        tools.opencode = fake("opencode");
        tools.antigravity = fake("agy");
        tools.runtime_dir = base.join("run");
        fs::create_dir(&tools.runtime_dir).unwrap();
        fs::write(&tools.antigravity.path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&tools.antigravity.path, fs::Permissions::from_mode(0o755)).unwrap();
        tools.accounts = base.join("cuentas");
        accounts::login(&tools, Backend::Antigravity, &[]).unwrap();
        let token = "antigravity/.gemini/antigravity-cli/antigravity-oauth-token-unified";
        fs::write(tools.accounts.join(token), TOKEN).unwrap();
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = SessionRequest {
            name: format!("test-agy-{}", id.trim_start_matches('.')),
            engine: Engine::new(Backend::Antigravity, None),
            mode: stardust_core::PermissionMode::Sandbox,
            repo,
            worktree,
            trees: None,
            state: base.join("guardado"),
            attachments: base.join("adjuntos"),
            resume: None,
            history: String::new(),
            commands: None,
            limits: Limits {
                memory_mb: 300,
                max_tasks: 64,
                timeout_secs: 30,
                max_log_bytes: 1 << 20,
            },
        };
        Self { _dir: dir, tools, request }
    }

    fn file(&self, name: &str, content: &[u8]) -> Attachment {
        fs::create_dir_all(&self.request.attachments).unwrap();
        let path = self.request.attachments.join(name);
        fs::write(&path, content).unwrap();
        Attachment { name: name.into(), path, bytes: content.len() as u64 }
    }

    fn kept(&self) -> PathBuf {
        self.request.state.join(".gemini/antigravity-cli/conversations")
    }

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
    commands: Vec<String>,
}

impl Chat {
    async fn say(&mut self, message: impl Into<Message>) {
        self.input.send(Input::Message(message.into())).await.unwrap();
    }

    async fn next(&mut self) -> Option<Result<String, Option<String>>> {
        loop {
            match self.heard.recv().await? {
                SessionEvent::Started { id } => self.id = Some(id),
                SessionEvent::Commands(all) => {
                    self.commands = all.into_iter().map(|c| c.name).collect();
                }
                SessionEvent::Relayed => self.relayed = true,
                SessionEvent::Text(text) if !text.trim().is_empty() => return Some(Ok(text)),
                SessionEvent::TurnEnded { error, .. } => {
                    return Some(Err(error.map(|e| said(e.into()))));
                }
                _ => {}
            }
        }
    }

    async fn text(&mut self) -> String {
        self.next().await.unwrap().unwrap()
    }

    async fn turn(&mut self, message: impl Into<Message>) -> String {
        self.say(message).await;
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

fn attach(text: &str, files: &[&Attachment]) -> Message {
    Message { text: text.into(), files: files.iter().copied().cloned().collect() }
}

async fn with<T>(
    f: &Fixture,
    request: SessionRequest,
    talk: impl AsyncFnOnce(&mut Chat) -> T,
) -> (Result<(), String>, T) {
    let (input, inputs) = mpsc::channel(8);
    let (events, heard) = mpsc::channel(8);
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let talk = async {
        let mut chat = Chat { input, heard, id: None, relayed: false, commands: vec![] };
        talk(&mut chat).await
    };
    let (result, value) = tokio::join!(run, talk);
    f.assert_clean();
    (result.map_err(said), value)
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

    let request =
        SessionRequest { resume: Some(id), history: "Person: uno\n\n".into(), ..f.request.clone() };
    let (result, ()) = with(&f, request.clone(), async |chat| {
        assert!(chat.turn("cuatro").await.ends_with(" 4 no"));
        assert!(!chat.relayed && chat.id.is_none());
    })
    .await;
    result.unwrap();

    fs::write(request.worktree.join("limite"), "").unwrap();
    let (result, ()) = with(&f, request.clone(), async |chat| {
        chat.say("cinco").await;
        let Some(Err(Some(error))) = chat.next().await else { panic!() };
        assert!(error.contains("429") && !chat.relayed);
        assert_eq!(chat.next().await, None);
    })
    .await;
    result.unwrap();
    fs::remove_file(request.worktree.join("limite")).unwrap();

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

        chat.say("ESPERA").await;
        chat.text().await;
        chat.interrupt().await;
        fs::remove_dir_all(f.kept()).unwrap();
        assert!(chat.turn("tres").await.ends_with(" 1 si"));
        assert!(chat.relayed);
        let kept = fs::read_dir(f.kept()).unwrap().next().unwrap().unwrap();
        let told = fs::read_to_string(kept.path()).unwrap();
        assert!(told.contains("Person: dos") && told.contains("Agent: "), "{told}");
        assert_eq!(told.matches("tres").count(), 1, "{told}");
    })
    .await;
    result.unwrap();
}

#[tokio::test]
async fn images_go_as_images_in_every_message() {
    let f = Fixture::new(AGENT).await;
    let image = f.file("a.png", b"\x89PNG\r\n\x1a\n...");
    let note = f.file("nota.txt", b"nota");
    let gone = Attachment { path: f.request.attachments.join("nada.png"), ..image.clone() };
    let (result, id) = with(&f, f.request.clone(), async |chat| {
        chat.turn(attach("uno", &[&image, &note])).await;
        chat.turn(attach("", &[&image])).await;
        chat.say(attach("ESPERA", &[&image])).await;
        chat.text().await;
        chat.interrupt().await;
        chat.turn(attach("cuatro", &[&image, &gone])).await;
        assert!(!chat.relayed);
        chat.id.take()
    })
    .await;
    result.unwrap();
    let request = SessionRequest { resume: id, ..f.request.clone() };
    let (result, _) =
        with(&f, request, async |chat| chat.turn(attach("cinco", &[&image])).await).await;
    result.unwrap();

    let kept = fs::read_dir(f.kept()).unwrap().next().unwrap().unwrap().path();
    let asked = fs::read_to_string(kept).unwrap();
    let asked: Vec<serde_json::Value> =
        asked.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(asked.len(), 5);
    for (asked, path) in asked.iter().zip([Some(&note), None, None, Some(&gone), None]) {
        let prompt = &asked["params"]["prompt"];
        assert_eq!(
            (&prompt[1]["type"], &prompt[1]["mimeType"]),
            (&"image".into(), &"image/png".into())
        );
        let text = prompt[0]["text"].as_str().unwrap();
        assert!(!text.contains("/a.png") && prompt[2].is_null(), "{text}");
        let path = path.map(|file| file.path.display().to_string());
        assert_eq!(text.contains("Attached files"), path.is_some());
        assert!(path.is_none_or(|path| text.contains(&path)), "{text}");
    }
}

#[tokio::test]
async fn a_command_goes_alone_and_the_next_message_brings_the_context() {
    let f = Fixture::new(AGENT).await;
    let asked = || -> Vec<String> {
        let kept = fs::read_dir(f.kept()).unwrap().next().unwrap().unwrap().path();
        let text = |line: &str| {
            let request: serde_json::Value = serde_json::from_str(line).unwrap();
            request["params"]["prompt"][0]["text"].as_str().unwrap().to_owned()
        };
        fs::read_to_string(kept).unwrap().lines().map(text).collect()
    };
    let history = "Person: uno\n\n".to_owned();
    let request = SessionRequest { history, ..f.request.clone() };
    let (result, id) = with(&f, request.clone(), async |chat| {
        chat.turn("/compact").await;
        assert_eq!(chat.commands, ["/compact"]);
        chat.turn("/compact lo de antes").await;
        chat.id.take()
    })
    .await;
    result.unwrap();
    assert_eq!(asked(), ["/compact", "/compact lo de antes"]);

    let request = SessionRequest { resume: id, ..request };
    let (result, ()) = with(&f, request.clone(), async |chat| {
        chat.turn("/home/x/a.rs está roto").await;
        chat.turn("dos").await;
    })
    .await;
    result.unwrap();
    let (result, _) = with(&f, request, async |chat| chat.turn("tres").await).await;
    result.unwrap();
    let asked = asked();
    let late = &asked[2];
    assert!(late.contains("worktree") && late.contains("Person: uno"), "{late}");
    assert!(late.ends_with("New message:\n\n/home/x/a.rs está roto"), "{late}");
    assert_eq!(asked[3..], ["dos", "tres"]);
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
    let history = "Person: uno\n\n".into();
    let request = SessionRequest { resume: id, history, ..f.request.clone() };
    let (result, ()) = with(&f, request, async |chat| {
        chat.say("dos").await;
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

#[tokio::test]
async fn jobs_and_sessions_ask_for_the_model_with_its_effort() {
    for (model, effort, sent) in [
        (Some("gemini-4-neon"), Some("high"), "gemini-4-neon-high\n"),
        (Some("gemini-4-neon-low"), None, "gemini-4-neon-low\n"),
        (Some("gemini-4-neon"), None, "gemini-4-neon\n"),
        (None, None, ""),
    ] {
        let f = Fixture::new(AGENT).await;
        let chosen = f.request.worktree.join("elegido");
        let take = || {
            let asked = fs::read_to_string(&chosen).unwrap_or_default();
            fs::remove_file(&chosen).ok();
            asked
        };
        let engine = Engine::new(Backend::Antigravity, model).with_effort(effort);

        let request = SessionRequest { engine: engine.clone(), ..f.request.clone() };
        let (result, id) = with(&f, request.clone(), async |chat| {
            chat.turn("uno").await;
            chat.id.take()
        })
        .await;
        result.unwrap();
        assert_eq!(take(), sent, "sesión nueva");

        let request = SessionRequest { resume: id, ..request };
        let (result, _) = with(&f, request, async |chat| chat.turn("dos").await).await;
        result.unwrap();
        assert_eq!(take(), sent, "sesión reanudada");

        let request = RunRequest {
            name: f.request.name.clone(),
            job: Job::Agent { prompt: "haz algo".into(), engine, may_ask: false },
            mode: stardust_core::PermissionMode::Sandbox,
            worktree: f.request.worktree.clone(),
            repo: f.request.repo.clone(),
            log_path: f.request.state.join("registro"),
            limits: f.request.limits,
            read_only: false,
        };
        let (events, _heard) = mpsc::channel(64);
        let outcome = run::run_with(&f.tools, request, events, CancellationToken::new()).await;
        assert!(matches!(outcome, Ok(Outcome::Done(_))), "{outcome:?}");
        assert_eq!(take(), sent, "job");
    }
}

async fn real() -> Fixture {
    let real = Tools::detect().unwrap().antigravity.path.canonicalize().unwrap();
    let mock = include_str!("fixtures/acp/antigravity/mock.py");
    let script = format!(
        r#"cat > /tmp/mock.py <<'FIN'
{mock}
FIN
/usr/bin/python3 -I /tmp/mock.py >&2 &
sleep 1
export GEMINI_API_KEY=clave-inventada GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:8080
export HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 NO_PROXY=127.0.0.1
mkdir -p /tmp/casa/.gemini/antigravity-cli
ln -s ~/.gemini/antigravity-cli/conversations ~/.gemini/antigravity-cli/brain /tmp/casa/.gemini/antigravity-cli/
echo '{{"modelProvider":"gemini"}}' > /tmp/casa/.gemini/antigravity-cli/settings.json
HOME=/tmp/casa exec {} "$@""#,
        real.display()
    );
    let mut f = Fixture::new(&script).await;
    f.request.limits.memory_mb = 1500;
    f.request.limits.max_tasks = 256;
    f
}

#[tokio::test]
#[ignore = "necesita agy instalado"]
async fn the_real_program_resumes() {
    let f = real().await;
    let mut request = f.request.clone();
    let (result, id) = with(&f, request.clone(), async |chat| {
        assert_eq!(chat.turn("PRIMERO").await.trim(), "PRIMERO");
        let offers = |name: &str| chat.commands.iter().any(|c| c == name);
        assert!(offers("/compact") && offers("/usage") && !offers("/schedule"));
        chat.say("SEGUNDO LENTO").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        chat.interrupt().await;
        assert_eq!(chat.turn("TERCERO").await.trim(), "PRIMERO+SEGUNDO+TERCERO");
        assert!(chat.turn("/usage").await.contains("Context:"));
        assert_eq!(chat.turn("/compact").await, "");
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

    for entry in fs::read_dir(f.kept()).unwrap() {
        fs::write(entry.unwrap().path(), "dañado").unwrap();
    }
    request.history = "Person: PRIMERO\n\n".into();
    let (result, ()) = with(&f, request, async |chat| {
        assert_eq!(chat.turn("SEGUNDO").await.trim(), "PRIMERO+SEGUNDO");
        assert!(chat.relayed);
    })
    .await;
    result.unwrap();
}

#[tokio::test]
#[ignore = "necesita agy instalado"]
async fn the_real_program_passes_the_files_to_the_model() {
    let f = real().await;
    let png = f.file("a.png", include_bytes!("fixtures/acp/antigravity/rojo.png"));
    let pdf = f.file("con espacio.pdf", include_bytes!("fixtures/acp/antigravity/hoja.pdf"));
    let note = f.file("nota.txt", "lo que dice la nota".as_bytes());
    let cut = f.file("cortada.png", &fs::read(&png.path).unwrap()[..60]);
    let fake = f.file("falsa.png", b"no soy una imagen");
    let (image, page) = ("+image/png:becf0cf3", "+application/pdf:794abaa4");
    let (result, id) = with(&f, f.request.clone(), async |chat| {
        let first = chat.turn(attach("PRIMERO", &[&png, &pdf])).await;
        assert_eq!(first.trim(), format!("PRIMERO{image}{page}"));
        chat.say(attach("SEGUNDO LENTO", &[&png])).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        chat.interrupt().await;
        let third = chat.turn(attach("TERCERO", &[&pdf])).await;
        assert_eq!(third.trim(), format!("PRIMERO+SEGUNDO+TERCERO{image}{page}{image}{page}"));
        assert!(!chat.relayed);
        chat.id.take()
    })
    .await;
    result.unwrap();

    let request = SessionRequest { resume: id, ..f.request.clone() };
    let (result, ()) = with(&f, request, async |chat| {
        let all = format!("{image}{page}{image}{page}{image}");
        let fourth = chat.turn(attach("CUARTO", &[&png])).await;
        assert_eq!(fourth.trim(), format!("PRIMERO+SEGUNDO+TERCERO+CUARTO{all}"));
        assert!(chat.turn(attach("LEE", &[&note])).await.contains("lo que dice la nota"));
        assert!(chat.turn(attach("LEE", &[&cut])).await.contains("invalid or corrupt image/png"));
        let said = chat.turn(attach("LEE", &[&fake])).await;
        assert!(said.contains("no soy una imagen"), "{said}");
        assert!(chat.turn("sigue").await.trim().ends_with(&all));
        chat.say(attach("CIEGO", &[&png])).await;
        let Some(Err(Some(error))) = chat.next().await else { panic!() };
        assert!(error.contains("image input is not supported"), "{error}");
        assert!(!chat.relayed);
    })
    .await;
    result.unwrap();
}
