#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use stardust_core::{Attachment, Backend, Engine};
use stardust_runtime::{
    Program, Tools, accounts,
    git::Repo,
    run::Limits,
    session::{self, Input, Message, SessionEvent, SessionRequest},
};
use tempfile::TempDir;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

fn said(error: anyhow::Error) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    stardust_runtime::problem::explain(&error)
}

const ID: &str = "20ae039a-cb6a-409e-9d70-ef825d042228";
const OTHER: &str = "11111111-2222-3333-4444-555555555555";

const FAKE: &str = r#"#!/bin/sh
id=NUEVO; resume=; model=falso
for arg; do case "$arg" in
  --model=*) model=${arg#--model=};;
  --resume=*) id=${arg#--resume=}; resume=1;;
  --no-session-persistence) echo 'no guarda nada' >&2; exit 1;;
esac; done
grep -q SESION "$CLAUDE_CONFIG_DIR/.credentials.json" || exit 1
dir=$CLAUDE_CONFIG_DIR/projects/-w; mkdir -p "$dir"; echo "$model" >> "$dir/arranques"; file=$dir/$id.jsonl
if [ "$resume" ] && ! [ -s "$file" ]; then
  error="No conversation found with session ID: $id"
  echo "{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"errors\":[\"$error\"],\"total_cost_usd\":0}"
  echo "$error" >&2; exit 1
fi
cost=$(cat "$dir/coste" 2>/dev/null || echo 0)
while read -r line; do
  case "$line" in *get_usage*)
    echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"stardust-gastado\",\"response\":{\"session\":{\"total_cost_usd\":$cost}}}}"
    continue;;
  esac
  printf '%s\n' "$line" >> "$file"
  echo "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"$id\",\"model\":\"$model\",\"slash_commands\":[\"mio\",\"clear\",\"model\",\"effort\",\"context\"]}"
  if [ "$model" = malo ]; then
    echo '{"type":"result","subtype":"success","is_error":true,"result":"There'"'"'s an issue with the selected model (malo).","total_cost_usd":0}'
    continue
  fi
  case "$line" in *caducado*)
    echo '{"type":"result","subtype":"success","is_error":true,"result":"Failed to authenticate. API Error: 401","total_cost_usd":0}'
    continue;;
  esac
  relay=; case "$line" in *'<conversation>'*) relay=-relevo;; esac
  echo "{\"type\":\"stream_event\",\"event\":{\"delta\":{\"text\":\"$(wc -l < "$file")$relay\"}}}"
  case "$line" in *muere*) sleep MARCA & kill -9 $$;; esac
  cost=$((cost + 1))
  echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"x\",\"total_cost_usd\":$cost}"
done
echo "$cost" > "$dir/coste"
"#;

struct Fixture {
    _dir: TempDir,
    tools: Tools,
    request: SessionRequest,
    mark: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        fs::create_dir(&repo).unwrap();
        let commit =
            "-c user.name=x -c user.email=x -c commit.gpgSign=false commit -q --allow-empty -m x";
        for args in ["init -q -b main", commit] {
            let mut git = Command::new("git");
            assert!(git.args(args.split(' ')).current_dir(&repo).status().unwrap().success());
        }
        let git = Repo::open(&repo, "main").await.unwrap();
        let head = git.head_of("main").await.unwrap();
        let worktree = git.prepare(&base.join("wt"), "sd/n", &[head]).await.unwrap().path;
        let name = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let name = format!("test-claude-{}", name.trim_start_matches('.'));

        let mut tools = Tools::detect().unwrap();
        let fake = |name: &str| Program { path: base.join(name) };
        tools.claude = fake("claude-falso");
        (tools.codex, tools.opencode, tools.antigravity) = (fake("no"), fake("no"), fake("no"));
        tools.runtime_dir = base.join("run");
        fs::create_dir(&tools.runtime_dir).unwrap();
        let mark = format!("98{}.{}", std::process::id(), base.as_os_str().len());
        fs::write(&tools.claude.path, FAKE.replace("NUEVO", ID).replace("MARCA", &mark)).unwrap();
        fs::set_permissions(&tools.claude.path, fs::Permissions::from_mode(0o755)).unwrap();
        tools.accounts = base.join("cuentas");
        accounts::login(&tools, Backend::Claude, &[]).unwrap();
        let session = tools.accounts.join("claude/.claude/.credentials.json");
        fs::write(session, "SESION").unwrap();

        let request = SessionRequest {
            name,
            engine: Engine::default(),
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
        Self { _dir: dir, tools, request, mark }
    }

    fn resuming(&self, id: &str) -> SessionRequest {
        let history = "Person: antes\n".into();
        SessionRequest { resume: Some(id.into()), history, ..self.request.clone() }
    }

    async fn talk(
        &self,
        request: SessionRequest,
        messages: &[impl Clone + Into<Message>],
    ) -> (Result<(), String>, Vec<SessionEvent>) {
        let (input, inputs) = mpsc::channel(8);
        let (events, mut heard) = mpsc::channel(8);
        let run = session::run_with(&self.tools, request, inputs, events, CancellationToken::new());
        let talk = async {
            let (mut input, mut all) = (Some(input), vec![]);
            let mut messages = messages.iter();
            let mut say = true;
            loop {
                if std::mem::take(&mut say) {
                    match messages.next() {
                        Some(message) => {
                            let message = Input::Message(message.clone().into());
                            input.as_ref().unwrap().send(message).await.unwrap();
                        }
                        None => input = None,
                    }
                }
                let Some(event) = heard.recv().await else { return all };
                say = matches!(event, SessionEvent::TurnEnded { .. });
                all.push(event);
            }
        };
        let both = async { tokio::join!(run, talk) };
        let (result, events) = timeout(Duration::from_secs(30), both).await.unwrap();
        assert!(!alive(&self.mark), "queda un proceso del agente");
        for file in files(&self.request.state) {
            let content = fs::read_to_string(&file).unwrap();
            assert!(!content.contains("FALSO") && !content.contains("RENOVAR"), "{file:?}");
            assert!(file.starts_with(self.request.state.join(".claude/projects")), "{file:?}");
        }
        (result.map_err(said), events)
    }
}

fn alive(mark: &str) -> bool {
    let commands = fs::read_dir("/proc").unwrap();
    commands
        .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
        .any(|cmd| String::from_utf8_lossy(&cmd).contains(mark))
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().map(|e| e.unwrap().path());
    entries.flat_map(|p| if p.is_dir() { files(&p) } else { vec![p] }).collect()
}

fn texts(events: &[SessionEvent]) -> Vec<&str> {
    let texts = events.iter().filter_map(|e| match e {
        SessionEvent::Text(text) => Some(text.as_str()),
        _ => None,
    });
    texts.collect()
}

fn costs(events: &[SessionEvent]) -> Vec<f64> {
    let cost = |e: &_| match e {
        SessionEvent::TurnEnded { spent, .. } => spent.cost_usd,
        _ => None,
    };
    events.iter().filter_map(cost).collect()
}

#[tokio::test]
async fn a_dead_agent_continues_its_conversation() {
    let f = Fixture::new().await;
    let (result, events) = f.talk(f.request.clone(), &["uno", "dos", "muere"]).await;
    assert!(result.unwrap_err().contains("terminó"));
    assert_eq!(events[0], SessionEvent::Started { id: ID.into() });
    assert_eq!(texts(&events), ["1", "2", "3"]);
    let SessionEvent::Commands(offered) = &events[2] else { panic!("{events:?}") };
    let names: Vec<_> = offered.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["/mio", "/context"]);
    assert_eq!(costs(&events), [1., 1.]);

    let (result, events) = f.talk(f.resuming(ID), &["cuatro"]).await;
    result.unwrap();
    assert_eq!((texts(&events), costs(&events)), (vec!["4"], vec![1.]));
    assert!(!events.contains(&SessionEvent::Relayed));

    let (result, events) = f.talk(f.resuming(ID), &["cinco", "seis"]).await;
    result.unwrap();
    assert_eq!((texts(&events), costs(&events)), (vec!["5", "6"], vec![1., 1.]));
}

#[tokio::test]
async fn images_reach_a_new_a_live_and_a_resumed_conversation() {
    let f = Fixture::new().await;
    let message = |name: &str| {
        let path = f.request.worktree.canonicalize().unwrap().join(name);
        fs::write(&path, format!("GIF89a{name}")).unwrap();
        Message { text: name.into(), files: vec![Attachment { name: name.into(), path, bytes: 0 }] }
    };
    f.talk(f.request.clone(), &["uno", "dos"].map(message)).await.0.unwrap();
    f.talk(f.resuming(ID), &["tres"].map(message)).await.0.unwrap();
    let kept = f.request.state.join(format!(".claude/projects/-w/{ID}.jsonl"));
    let heard = fs::read_to_string(&kept).unwrap();
    for (line, data) in heard.lines().zip(["R0lGODlhdW5v", "R0lGODlhZG9z", "R0lGODlhdHJlcw=="]) {
        assert!(line.contains(&format!(r#""data":"{data}""#)), "{line}");
    }
    assert_eq!(heard.lines().count(), 3);

    let (result, events) = f.talk(f.resuming(OTHER), &["cuatro"].map(message)).await;
    result.unwrap();
    assert!(events.contains(&SessionEvent::Relayed));
    let heard = fs::read_to_string(&kept).unwrap();
    assert!(heard.lines().count() == 1 && heard.contains(r#""data":"R0lGODlhY3VhdHJv""#));
    assert!(heard.contains("<conversation>") && heard.contains(r#""media_type":"image/gif""#));
}

#[tokio::test]
async fn a_lost_conversation_is_relayed_but_an_expired_login_is_not() {
    let f = Fixture::new().await;
    f.talk(f.request.clone(), &["uno"]).await.0.unwrap();

    let (result, events) = f.talk(f.resuming(ID), &["caducado", "tres"]).await;
    result.unwrap();
    assert!(!events.contains(&SessionEvent::Relayed));
    assert_eq!(texts(&events), ["3"]);

    let (result, events) = f.talk(f.resuming(OTHER), &["hola", "sigue"]).await;
    result.unwrap();
    assert_eq!(events[..2], [SessionEvent::Relayed, SessionEvent::Started { id: ID.into() }]);
    assert_eq!((texts(&events), costs(&events)), (vec!["1-relevo", "2"], vec![1., 1.]));
}

#[tokio::test]
async fn the_model_changes_between_messages_and_a_bad_one_is_undone() {
    let f = Fixture::new().await;
    let engine = |model| Engine::new(Backend::Claude, Some(model));
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(64);
    let request = SessionRequest { engine: engine("uno"), ..f.request.clone() };
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    let talk = async {
        let mut turns = vec![];
        for model in ["uno", "dos", "dos", "malo", "dos"] {
            input.send(Input::Engine(engine(model))).await.unwrap();
            input.send(Input::Message("hola".into())).await.unwrap();
            let mut turn = vec![];
            while !matches!(turn.last(), Some(SessionEvent::TurnEnded { .. })) {
                turn.push(heard.recv().await.unwrap());
            }
            turns.push(turn);
        }
        drop(input);
        turns
    };
    let both = async { tokio::join!(run, talk) };
    let (result, turns) = timeout(Duration::from_secs(30), both).await.unwrap();
    result.unwrap();
    let models: Vec<Vec<_>> = turns
        .iter()
        .map(|turn| {
            let model = |e: &_| match e {
                SessionEvent::Model(model) => Some(model.clone()),
                _ => None,
            };
            turn.iter().filter_map(model).collect()
        })
        .collect();
    assert_eq!(models, [vec!["uno"], vec!["dos"], vec!["dos"], vec!["malo", "dos"], vec!["dos"]]);
    let said: Vec<_> = turns.iter().flat_map(|turn| texts(turn)).collect();
    assert_eq!(said, ["1", "2", "3", "5", "6"], "la conversación sigue");
    let refused = SessionEvent::Refused { refused: engine("malo"), kept: engine("dos") };
    assert!(turns[3].contains(&refused));
    let spent: Vec<_> = turns.iter().flat_map(|turn| costs(turn)).collect();
    assert_eq!(spent, [1.; 5]);
    let starts = fs::read_to_string(f.request.state.join(".claude/projects/-w/arranques")).unwrap();
    assert_eq!(starts.lines().collect::<Vec<_>>(), ["uno", "dos", "malo", "dos"]);
}
