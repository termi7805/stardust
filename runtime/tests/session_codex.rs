#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use stardust_core::{Attachment, Backend, Engine};
use stardust_runtime::{
    Tools, accounts,
    git::Repo,
    run::Limits,
    session::{self, Input, Message, SessionEvent, SessionRequest},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ID: &str = "01a2a8c7-4e23-78a2-bd5a-ecf84b007387";

const CODEX: &str = r#"#!/bin/sh
echo "$*" >> args
for arg do
  case $arg in --image=*) cat "${arg#--image=}" >> vistas || exit 6;; esac
done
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
  *delega*)
    hija=~/.codex/sessions/2026/rollout-2026-hija.jsonl
    lanza='"id":"item_1","type":"collab_tool_call","tool":"spawn_agent","receiver_thread_ids":["hija"]'
    echo "{\"type\":\"item.completed\",\"item\":{$lanza,\"status\":\"completed\"}}"
    dice='"type":"item_completed","thread_id":"hija","item":{"type":"AgentMessage","content":[{"type":"Text","text":'
    echo "{\"payload\":{$dice\"miro\"}]}}}" >> $hija
    while [ ! -e termina ]; do sleep 0.05; done
    echo "{\"payload\":{$dice\"listo\"}]}}}" >> $hija
    echo '{"type":"item.completed","item":{"id":"item_2","type":"sub_agent_activity","kind":"completed"}}';;
  *muere*) kill -9 $$;;
  *mala*)
    echo '{"type":"turn.failed","error":{"message":"Invalid image in your last message. Please remove it and try again."}}'
    exit 1;;
  *limite*)
    echo '{"type":"turn.failed","error":{"message":"You’ve hit your usage limit."}}'
    exit 1;;
esac
echo "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_1\",\"type\":\"agent_message\",\"text\":\"van $(grep -c mensaje $hilo)\"}}"
van=$(grep -c mensaje $hilo)
echo "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":$van,\"output_tokens\":$van}}"
"#;

struct Fixture {
    _dir: TempDir,
    base: PathBuf,
    tools: Tools,
    request: SessionRequest,
    mark: String,
}

impl Fixture {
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
        tools.codex.path = base.join("codex-falso");
        tools.accounts = base.join("cuentas");
        fs::write(&tools.codex.path, CODEX.replace("ID", ID).replace("MARCA", mark)).unwrap();
        fs::set_permissions(&tools.codex.path, fs::Permissions::from_mode(0o755)).unwrap();
        accounts::login(&tools, Backend::Codex, &[]).unwrap();
        fs::write(tools.accounts.join("codex/auth.json"), "ACCESO").unwrap();
        let id = base.file_name().unwrap().to_str().unwrap().to_lowercase();
        let request = SessionRequest {
            name: format!("test-codex-{}", id.trim_start_matches('.')),
            engine: Engine::new(Backend::Codex, Some("un-modelo")),
            mode: stardust_core::PermissionMode::Sandbox,
            repo,
            worktree,
            trees: None,
            state: base.join("estado"),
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
        Self { _dir: dir, base, tools, request, mark: mark.into() }
    }

    fn file(&self, name: &str, content: &[u8]) -> Attachment {
        fs::create_dir_all(&self.request.attachments).unwrap();
        let path = self.request.attachments.join(name);
        fs::write(&path, content).unwrap();
        Attachment { name: name.into(), path, bytes: content.len() as u64 }
    }

    async fn talk(&self, resume: Option<&str>, history: &str, messages: &[&str]) -> Vec<String> {
        let messages: Vec<_> = messages.iter().map(|&message| message.into()).collect();
        self.send(resume, history, &messages).await
    }

    async fn send(&self, resume: Option<&str>, history: &str, messages: &[Message]) -> Vec<String> {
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
                input.send(Input::Message(message.clone())).await.unwrap();
                loop {
                    let event = heard.recv().await.expect("la sesión sigue");
                    if matches!(event, SessionEvent::Step { .. }) {
                        input.send(Input::Interrupt).await.unwrap();
                    }
                    if event != SessionEvent::Commands(vec![]) {
                        said.push(show(&event));
                    }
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
        SessionEvent::TurnEnded { error: None, spent } => {
            assert_eq!(spent.cost_usd, None);
            format!("fin {}", spent.tokens.map_or("?".into(), |tokens| tokens.to_string()))
        }
        SessionEvent::TurnEnded { error: Some(error), .. } => {
            stardust_texts::set_lang(stardust_texts::Lang::Es);
            format!("mal: {}", stardust_texts::failure(error))
        }
        other => format!("{other:?}"),
    }
}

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
    assert_eq!(said[..4], [&started, "van 1", "fin 2", "van 2"]);
    assert_eq!(said[4..7], ["fin 2", "+Bash", "mal: detenido por ti"]);
    assert_eq!(
        said[7..],
        [
            "mal: Codex ha llegado a su límite de uso: You’ve hit your usage limit.",
            "van 5",
            "fin 6"
        ]
    );
    let args = f.read("args");
    let args: Vec<_> = args.lines().collect();
    assert!(args[0].ends_with("--model=un-modelo -") && !args[0].contains("resume"), "{args:?}");
    assert!(args[1..].iter().all(|a| a.ends_with(&format!("resume {ID} -"))), "{args:?}");
    assert!(!args.iter().any(|a| a.contains("effort")), "{args:?}");
    assert_eq!(f.read("entrada").matches("isolated Stardust worktree").count(), 1);
    f.check_kept();
}

#[tokio::test]
async fn a_command_goes_alone_and_the_next_message_brings_the_place() {
    let f = Fixture::new("7305.41").await;
    f.talk(None, "", &["/revisar", "dos", "tres"]).await;
    let heard = f.read("entrada");
    assert!(heard.starts_with("/revisar\nYou work in an isolated Stardust worktree"), "{heard}");
    assert!(heard.ends_with("\n\ndos\ntres\n"), "{heard}");
    f.check_kept();
}

#[tokio::test]
async fn the_skills_of_the_project_are_offered() {
    let f = Fixture::new("7306.41").await;
    let skill = f.request.worktree.join(".agents/skills/revisar");
    fs::create_dir_all(&skill).unwrap();
    let head = "---\nname: revisar\ndescription: Mira \u{202e}todo\n---\n";
    fs::write(skill.join("SKILL.md"), head).unwrap();
    let said = f.talk(None, "", &["$revisar esto", "dos"]).await;
    let offered =
        r#"Commands([AgentCommand { name: "$revisar", description: Some("Mira ‹U+202E›todo") }])"#;
    assert_eq!(said, [&format!("id {ID}"), offered, "van 1", "fin 2", offered, "van 2", "fin 2"]);
    let heard = f.read("entrada");
    assert!(heard.starts_with("You work in an isolated Stardust worktree"), "{heard}");
    assert!(heard.ends_with("\n\n$revisar esto\ndos\n"), "{heard}");
}

#[tokio::test]
async fn effort_reaches_new_and_resumed_turns() {
    let mut f = Fixture::new("7304.41").await;
    f.request.engine = f.request.engine.clone().with_effort(Some("xhigh"));
    f.talk(None, "", &["uno", "dos"]).await;
    let args = f.read("args");
    let args: Vec<_> = args.lines().collect();
    let effort = r#"--model=un-modelo --config=model_reasoning_effort="xhigh""#;
    assert_eq!(args.len(), 2);
    assert!(args[0].ends_with(&format!("{effort} -")), "{args:?}");
    assert!(args[1].ends_with(&format!("{effort} resume {ID} -")), "{args:?}");
}

#[tokio::test]
async fn a_dead_agent_or_daemon_is_resumed() {
    let f = Fixture::new("7302.41").await;
    let said = f.talk(None, "", &["muere", "dos"]).await;
    assert!(said[1].starts_with("mal: Codex terminó"), "{said:?}");
    assert_eq!(said[2..], ["van 2", "fin 4"]);

    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(64);
    let request = SessionRequest { resume: Some(ID.into()), ..f.request.clone() };
    input.send(Input::Message("cuelga".into())).await.unwrap();
    let run = session::run_with(&f.tools, request, inputs, events, CancellationToken::new());
    tokio::select! {
        result = run => panic!("{result:?}"),
        () = async {
            assert_eq!(heard.recv().await, Some(SessionEvent::Commands(vec![])));
            assert_eq!(show(&heard.recv().await.unwrap()), "+Bash");
        } => {}
    }
    let start = Instant::now();
    while alive(&f.mark) > 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "quedan procesos");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut f = f;
    f.request.name.push_str("-b");
    assert_eq!(f.talk(Some(ID), "lo de antes", &["cuatro"]).await, ["van 4", "fin ?"]);
    assert!(!f.read("entrada").contains("lo de antes"));
    f.check_kept();
}

#[tokio::test]
async fn a_subagent_is_heard_while_it_works() {
    let f = Fixture::new("7319.41").await;
    let (input, inputs) = mpsc::channel(8);
    let (events, mut heard) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let run = session::run_with(&f.tools, f.request.clone(), inputs, events, cancel);
    input.send(Input::Message("delega".into())).await.unwrap();
    let talk = async {
        let mut all = vec![];
        loop {
            let event = heard.recv().await.expect("la sesión sigue");
            if let SessionEvent::Subagent { event, .. } = &event
                && show(event) == "miro"
            {
                fs::write(f.request.worktree.join("termina"), "").unwrap();
            }
            let ended = matches!(event, SessionEvent::TurnEnded { .. });
            all.push(event);
            if ended {
                drop(input);
                return all;
            }
        }
    };
    let (result, all) = tokio::join!(run, talk);
    result.unwrap();
    let at = all.iter().position(|e| matches!(e, SessionEvent::Step { .. })).unwrap();
    let SessionEvent::Step { id: step, tool, .. } = &all[at] else { panic!() };
    assert_eq!(tool, "Agent");
    let said = |text: &str| SessionEvent::Subagent {
        id: step.clone(),
        event: Box::new(SessionEvent::Text(format!("\n\n{text}"))),
    };
    let ended = SessionEvent::StepEnded { id: step.clone(), failed: false };
    assert_eq!(all[at + 1..at + 4], [said("miro"), said("listo"), ended]);
}

#[tokio::test]
async fn a_lost_conversation_is_relayed() {
    let f = Fixture::new("7303.41").await;
    let said = f.talk(Some(ID), "Person: lo de antes\n\n", &["sigue", "y más"]).await;
    assert_eq!(said, ["relevo", &format!("id {ID}"), "van 1", "fin 2", "van 2", "fin 2"]);
    let heard = f.read("entrada");
    assert_eq!(heard.matches("lo de antes").count(), 1);
    assert!(
        heard.starts_with("You work in an isolated Stardust worktree") && heard.contains("sigue")
    );
    f.check_kept();
}

#[tokio::test]
async fn images_go_apart_and_the_rest_by_path() {
    let f = Fixture::new("7307.41").await;
    let image = f.file("a.png", b"\x89PNG\r\n\x1a\nuna\n");
    let odd = f.file("con espacio, coma y ñ.gif", b"GIF89aotra\n");
    let (pdf, fake) = (f.file("a.pdf", b"%PDF-1.4"), f.file("falsa.png", b"texto"));
    let gone = Attachment { path: f.request.attachments.join("borrada.png"), ..image.clone() };
    let say = |text: &str, files: &[&Attachment]| Message {
        text: text.into(),
        files: files.iter().map(|&file| file.clone()).collect(),
    };
    let messages = [
        say("uno", &[&image, &odd, &pdf]),
        say("cuelga", &[&image]),
        say("", &[&odd]),
        say("tres", &[&fake, &gone]),
    ];
    let said = f.send(None, "", &messages).await;
    assert_eq!(said[said.len() - 2..], ["van 4", "fin 2"], "{said:?}");
    let args = f.read("args");
    let args: Vec<_> = args.lines().collect();
    let shown = format!("--image={}", image.path.display());
    assert!(args[0].ends_with(&format!(" {shown} --image=/tmp/adjunto-1 -")), "{args:?}");
    assert!(args[1].ends_with(&format!(" {shown} resume {ID} -")), "{args:?}");
    assert!(args[2].ends_with(&format!(" --image=/tmp/adjunto-1 resume {ID} -")), "{args:?}");
    assert!(!args[3].contains("--image"), "{args:?}");
    let seen = fs::read(f.request.worktree.join("vistas")).unwrap();
    let all = [&image, &odd, &image, &odd].map(|file| fs::read(&file.path).unwrap());
    assert_eq!(seen, all.concat());
    let heard = f.read("entrada");
    let path = |file: &Attachment| format!("- {}\n", file.path.display());
    assert!(!heard.contains(&path(&image)));
    for file in [&odd, &pdf, &fake, &gone] {
        assert_eq!(heard.matches(&path(file)).count(), 1, "{heard}");
    }
}

#[tokio::test]
async fn a_rejected_image_does_not_block_the_conversation() {
    let f = Fixture::new("7308.41").await;
    let said = f.talk(None, "", &["uno", "mala", "dos"]).await;
    let bad = "mal: Invalid image in your last message. Please remove it and try again.";
    let id = format!("id {ID}");
    assert_eq!(said, [&id, "van 1", "fin 2", "relevo", &id, bad, "van 2", "fin 4"]);
}

#[tokio::test]
async fn a_model_without_images_is_told() {
    let f = Fixture::new("7309.41").await;
    let models = r#"{"models":[{"slug":"un-modelo","input_modalities":["text"]}]}"#;
    fs::write(f.tools.accounts.join("codex/models_cache.json"), models).unwrap();
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    let files = vec![f.file("a.png", b"\x89PNG\r\n\x1a\n")];
    let messages = [Message { text: "uno".into(), files }, "dos".into()];
    let said = f.send(None, "", &messages).await;
    assert!(said[2].starts_with("un-modelo no admite imágenes"), "{said:?}");
    assert_eq!([&said[1], &said[3], &said[4], &said[5]], ["van 1", "fin 2", "van 2", "fin 2"]);
}
