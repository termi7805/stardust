#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

use stardust_core::{Attachment, Backend, Engine, Failure, Problem, Spent};
use stardust_runtime::{
    Tools,
    git::Repo,
    run::{self, Job, Limits, RunEvent, RunRequest},
    session::{self, Input, Message, SessionEvent, SessionRequest},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const AGENT: &str = r#"#!/bin/sh
db=$HOME/.local/share/opencode/$OPENCODE_DB
printf '%s\n' "$*" >> args
if [ "$1" = acp ]; then
  while read -r line; do
    n=$(echo "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
    result='{}'
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1}';;
      *'"session/set_config_option"'*) echo "$line" >> ajustes;;
      *'"session/prompt"'*)
        result='{"stopReason":"end_turn"}'
        state='{"status":"completed"}'
        if [ -e falla ]; then
          state='{"status":"failed","error":{"message":"sin resumen"}}'
        else
          id=$(head -n 1 "$db"); printf '%s\nresumen\n' "$id" > "$db"
        fi
        meta="{\"sessionUpdate\":\"session_info_update\",\"_meta\":{\"opencode/compaction\":$state}}"
        echo "{\"method\":\"session/update\",\"params\":{\"update\":$meta}}";;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$n,\"result\":$result}"
  done
  exit 0
fi
message=$(cat)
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
job="\"metadata\":{\"metadata\":{\"sessionID\":\"hija\"}},\"time\":{\"start\":5}"
sub="{\"type\":\"tool_use\",\"sessionID\":\"$id\",\"part\":{\"partID\":\"s\",\"tool\":\"subagent\",\"state\":{\"status\":\"completed\",\"input\":{\"description\":\"mira\"},$job}}}"
case "$last" in
  *delega*)
    cat ~/.config/opencode/plugins/stardust.js > complemento
    echo 'un aviso cualquiera' >&2
    echo '{"stardust":"watching"}' >&2
    echo "$sub"; echo "$paid"
    while [ ! -e termina ]; do sleep 0.05; done
    echo '{"stardust":{"inside":"hija","text":"miro"}}' >&2
    echo "{\"stardust\":{\"child\":\"hija\",\"status\":\"$(cat termina)\",\"at\":9}}" >&2
    rm termina; sleep 0.2;;
esac
case "$last" in
  *muere*) echo "$paid"; kill -9 $$;;
  *lento*) echo "$paid"; echo "$tool"; setsid sleep MARCA & sleep MARCA;;
  *limite*) echo "{\"type\":\"error\",\"sessionID\":\"$id\",\"error\":{\"message\":\"rate limit\",\"status\":429}}"; exit 1;;
esac
text=$(tail -n +2 "$db" | tr '\n' ',')
echo "{\"type\":\"text\",\"sessionID\":\"$id\",\"part\":{\"text\":\"$text\"}}"
echo "$paid"
"#;

const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x10\0\0\0\x10\x08\x02\0\0\0\x90\x91h6\0\0\0\
    \x17IDATx\x9cc\xf8\xcf\xc0@\x12\"M\xf5\xa8\x86Q\rCJ\x03\0\x90\xf9\xff\x01\xf9\xe1\xfax\0\0\0\0\
    IEND\xaeB`\x82";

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
    offered: Vec<String>,
}

impl Talk {
    async fn hear(&mut self) -> SessionEvent {
        loop {
            let heard = tokio::time::timeout(Duration::from_secs(20), self.heard.recv()).await;
            match heard.expect("no contesta").expect("ha terminado") {
                SessionEvent::Commands(all) => {
                    self.offered = all.into_iter().map(|command| command.name).collect();
                }
                event => return event,
            }
        }
    }

    async fn say(&mut self, text: &str) -> Vec<SessionEvent> {
        self.input.send(Input::Message(text.into())).await.unwrap();
        self.rest().await
    }

    async fn show(&mut self, text: &str, files: &[&Path]) -> Vec<SessionEvent> {
        self.input.send(Input::Message(showing(text, files))).await.unwrap();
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

fn showing(text: &str, files: &[&Path]) -> Message {
    let attached = |path: &&Path| Attachment {
        name: path.file_name().unwrap().to_string_lossy().into(),
        path: path.to_path_buf(),
        bytes: fs::metadata(path).map_or(0, |meta| meta.len()),
    };
    Message { text: text.into(), files: files.iter().map(attached).collect() }
}

fn started(events: &[SessionEvent]) -> Option<&str> {
    events.iter().find_map(|event| match event {
        SessionEvent::Started { id } => Some(id.as_str()),
        _ => None,
    })
}

fn subagent(id: &str, detail: &str) -> SessionEvent {
    SessionEvent::Step { id: id.into(), tool: "subagent".into(), detail: detail.into() }
}

fn answer(text: &str) -> SessionEvent {
    SessionEvent::Text(format!("\n\n{text}"))
}

fn ended(event: Option<&SessionEvent>) -> (Option<f64>, String) {
    match event {
        Some(SessionEvent::TurnEnded { spent, error }) => {
            (spent.cost_usd, error.as_ref().map_or(String::new(), Failure::raw))
        }
        other => panic!("{other:?}"),
    }
}

async fn prepare(base: &Path, program: &str, provider: &str) -> (Tools, SessionRequest) {
    let base = base.canonicalize().unwrap();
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

    let mut tools = Tools::detect().unwrap();
    tools.opencode.path = base.join("opencode-falso");
    tools.opencode_keys = base.join("auth.json");
    tools.runtime_dir = base.join("run");
    fs::create_dir(&tools.runtime_dir).unwrap();
    fs::write(&tools.opencode.path, program).unwrap();
    fs::set_permissions(&tools.opencode.path, fs::Permissions::from_mode(0o755)).unwrap();
    save_key(&tools, provider, "CLAVE-1");

    let name = base.file_name().unwrap().to_str().unwrap().to_lowercase();
    let request = SessionRequest {
        name: format!("test-{}", name.trim_start_matches('.')),
        engine: Engine::new(Backend::Opencode, Some("a/modelo")).with_effort(Some("high")),
        mode: stardust_core::PermissionMode::Sandbox,
        repo,
        worktree,
        trees: None,
        state: base.join("estado"),
        attachments: base.join("adjuntos"),
        resume: None,
        history: String::new(),
        commands: None,
        limits: Limits { memory_mb: 300, max_tasks: 64, timeout_secs: 30, max_log_bytes: 1 << 20 },
    };
    (tools, request)
}

async fn prepare_real(base: &Path, mark: &str) -> (Tools, SessionRequest) {
    let real = Tools::detect().unwrap().opencode.path.canonicalize().unwrap();
    let mock = include_str!("fixtures/sessions/opencode/mock.py").replace("MARCA", mark);
    let script = format!(
        r#"#!/bin/sh
cat > /tmp/mock.py <<'FIN'
{mock}
FIN
/usr/bin/python3 -I /tmp/mock.py >&2 &
sleep 1
export HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 NO_PROXY=127.0.0.1
exec ./programa "$@"
"#
    );
    let (tools, mut request) = prepare(base, &script, "openai").await;
    request.engine = Engine::new(Backend::Opencode, Some("openai/gpt-5.5"));
    request.limits.memory_mb = 1500;
    request.limits.max_tasks = 256;
    fs::copy(real, request.worktree.join("programa")).unwrap();
    (tools, request)
}

fn save_key(tools: &Tools, provider: &str, key: &str) {
    let auth = format!(r#"{{"{provider}":{{"type":"api","key":"{key}"}}}}"#);
    fs::write(&tools.opencode_keys, auth).unwrap();
}

fn open(
    tools: &Tools,
    request: &SessionRequest,
) -> (impl Future<Output = anyhow::Result<()>>, Talk) {
    let (input, inputs) = mpsc::channel(8);
    let (events, heard) = mpsc::channel(64);
    let (tools, request) = (tools.clone(), request.clone());
    let run = async move {
        session::run_with(&tools, request, inputs, events, CancellationToken::new()).await
    };
    (run, Talk { input, heard, offered: vec![] })
}

#[tokio::test]
async fn each_message_continues_the_saved_conversation() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mark = format!("98{}", std::process::id());
    let (tools, mut request) = prepare(dir.path(), &AGENT.replace("MARCA", &mark), "a").await;
    let (worktree, state) = (request.worktree.clone(), request.state.clone());
    let saved = state.join(".local/share/opencode/stardust/opencode.db");

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        let first = talk.say("uno").await;
        let id = started(&first).unwrap().to_owned();
        assert_eq!(first[1..], [answer("uno,"), first.last().unwrap().clone()]);
        assert_eq!(ended(first.last()), (Some(0.5), String::new()));

        save_key(&tools, "a", "CLAVE-2");
        let second = talk.say("dos").await;
        assert_eq!((started(&second), &second[0]), (None, &answer("uno,dos,")));
        assert_eq!(ended(second.last()), (Some(0.5), String::new()));

        let killed = talk.say("muere").await;
        assert_eq!(ended(killed.last()).0, Some(0.5));
        assert!(matches!(killed.last(), Some(SessionEvent::TurnEnded { error: Some(_), .. })));
        assert_eq!(talk.say("tres").await[0], answer("uno,dos,muere,tres,"));

        let limited = talk.say("limite").await;
        assert_eq!(ended(limited.last()).1, "rate limit (429)");
        assert_eq!((limited.len(), ended(limited.last()).0), (1, None));

        talk.input.send(Input::Message("lento".into())).await.unwrap();
        assert!(matches!(talk.hear().await, SessionEvent::Step { .. }));
        assert!(alive(&mark) > 0);
        talk.input.send(Input::Interrupt).await.unwrap();
        let interrupted = talk.rest().await;
        let stopped = SessionEvent::TurnEnded {
            spent: Spent { tokens: None, cost_usd: Some(0.5) },
            error: Some(Problem::Stopped.into()),
        };
        assert_eq!(interrupted.last(), Some(&stopped));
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
    let args = read("args");
    assert!(!args.contains("--archived"));
    assert!(args.lines().all(|line| line.contains("--model=a/modelo#high")), "{args}");
    assert!(args.lines().any(|line| line.contains("--continue")), "{args}");

    fs::remove_file(worktree.join("args")).unwrap();
    request.engine.effort = None;
    request.resume = Some(id.clone());
    request.history = "Person: uno\n".into();
    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        assert!(
            matches!(&talk.say("sigo").await[0], SessionEvent::Text(t) if t.contains("fin,sigo,"))
        );

        fs::remove_file(&saved).unwrap();
        let relayed = talk.say("perdida").await;
        assert_eq!(relayed[0], SessionEvent::Relayed);
        let new = started(&relayed).unwrap().to_owned();
        assert_ne!(new, id);
        assert_eq!(relayed[2], answer("perdida,"));
        fs::write(&saved, "dañada").unwrap();
        let relayed = talk.say("rota").await;
        assert_eq!((&relayed[0], &relayed[2]), (&SessionEvent::Relayed, &answer("rota,")));
        let last = started(&relayed).unwrap().to_owned();
        assert!(![&id, &new].contains(&&last));
        drop(talk);
        last
    };
    let (result, last) = tokio::join!(run, talking);
    result.unwrap();
    assert_eq!(alive(&mark), 0);
    assert!(!contains(&state, "CLAVE"));
    let args = read("args");
    assert!(args.lines().all(|line| line.contains("--model=a/modelo ")), "{args}");

    let own = worktree.join(".opencode/command");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("saluda.md"), "---\nmodel: a/otro\n---\nhola $1").unwrap();
    fs::write(own.join("concha.md"), "dice !`printf \"it's $((1 + 1))\" >&2` y $ARGUMENTS")
        .unwrap();
    fs::remove_file(worktree.join("args")).unwrap();
    request.engine.effort = Some("high".into());
    request.resume = Some(last);
    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        assert_eq!(talk.say("/saluda ana").await[0], answer("rota,hola ana,"));
        assert_eq!(talk.offered, ["/compact", "/concha", "/saluda"]);
        let shell = talk.say("/concha 'x'").await;
        assert_eq!(shell[0], answer("rota,hola ana,dice it's 2 y 'x',"));

        let compacted = talk.say("/compact").await;
        assert!(matches!(&compacted[0], SessionEvent::Text(_)), "{compacted:?}");
        assert_eq!((compacted.len(), ended(compacted.last()).1), (2, String::new()));
        assert_eq!(talk.say("sigo").await[0], answer("resumen,sigo,"));
        fs::write(worktree.join("falla"), "").unwrap();
        let failed = talk.say("/compact").await;
        assert_eq!((failed.len(), ended(failed.last()).1), (1, "sin resumen".into()));
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
    assert!(read("ajustes").contains(r#""value":"a/modelo/high""#));
    let args = read("args");
    let first = args.lines().next().unwrap();
    assert!(first.ends_with("--continue") && first.contains("--model=a/otro "), "{args}");
    assert!(!contains(&state, "CLAVE"));

    request.resume = None;
    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        fs::remove_file(worktree.join("args")).unwrap();
        let nothing = talk.say("/compact").await;
        assert!(matches!(&nothing[0], SessionEvent::Text(_)), "{nothing:?}");
        assert_eq!((nothing.len(), ended(nothing.last()).1), (2, String::new()));
        assert!(!worktree.join("args").exists());
        assert_eq!(talk.say("/saluda eva").await[1], answer("hola eva,"));
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
}

#[tokio::test]
async fn a_subagent_is_seen_while_it_works() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, request) = prepare(dir.path(), AGENT, "a").await;
    let finish = request.worktree.join("termina");
    let ended_step = |failed| SessionEvent::StepEnded { id: "s".into(), failed };
    let silent = Duration::from_millis(300);

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        talk.say("uno").await;
        for (status, failed) in [("completed", false), ("error", true)] {
            talk.input.send(Input::Message("delega".into())).await.unwrap();
            assert_eq!(talk.hear().await, subagent("s", "mira"));
            assert!(tokio::time::timeout(silent, talk.hear()).await.is_err());
            fs::write(&finish, status).unwrap();
            let (id, event) = ("s".into(), Box::new(answer("miro")));
            assert_eq!(talk.hear().await, SessionEvent::Subagent { id, event });
            assert_eq!(talk.hear().await, ended_step(failed));
            let rest = talk.rest().await;
            assert!(matches!(&rest[..], [SessionEvent::Text(_), _]), "{rest:?}");
            assert_eq!(ended(rest.last()).1, "");
        }

        talk.input.send(Input::Message("delega".into())).await.unwrap();
        assert_eq!(talk.hear().await, subagent("s", "mira"));
        talk.input.send(Input::Interrupt).await.unwrap();
        let stopped = SessionEvent::TurnEnded {
            spent: Spent { tokens: None, cost_usd: Some(0.5) },
            error: Some(Problem::Stopped.into()),
        };
        assert_eq!(talk.rest().await, [stopped]);
        assert!(matches!(talk.say("dos").await[0], SessionEvent::Text(_)));
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
    let plugin = fs::read_to_string(request.worktree.join("complemento")).unwrap();
    assert_eq!(plugin, include_str!("../src/session/opencode/plugin.js"));
}

#[tokio::test]
#[ignore = "necesita OpenCode instalado"]
async fn the_real_program_tells_a_workflow_when_a_subagent_works() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, request) = prepare_real(dir.path(), "1").await;
    let settings =
        r#"{"providers":{"openai":{"settings":{"baseURL":"http://127.0.0.1:8080/v1"}}}}"#;
    fs::write(request.worktree.join("opencode.json"), settings).unwrap();
    let request = RunRequest {
        name: request.name,
        job: Job::Agent { prompt: "SUBAGENTE".into(), engine: request.engine, may_ask: false },
        mode: stardust_core::PermissionMode::Sandbox,
        worktree: request.worktree,
        repo: request.repo,
        log_path: dir.path().join("log"),
        limits: request.limits,
        read_only: false,
    };
    let (events, mut heard) = mpsc::channel(256);
    let outcome = run::run_with(&tools, request, events, CancellationToken::new()).await;
    assert!(matches!(outcome, Ok(run::Outcome::Done(_))), "{outcome:?}");
    let mut seen = vec![];
    while let Some(event) = heard.recv().await {
        seen.push(event);
    }
    let at = |wanted: fn(&RunEvent) -> bool| seen.iter().position(wanted).unwrap();
    let began = at(|e| matches!(e, RunEvent::StepStarted { tool, .. } if tool == "subagent"));
    let done = at(|e| matches!(e, RunEvent::StepEnded { failed: false, .. }));
    let said = |event: &RunEvent| matches!(event, RunEvent::Text(_));
    assert!(began < done && seen[began..done].iter().any(said), "{seen:?}");
    assert!(!fs::read_to_string(dir.path().join("log")).unwrap().contains("{\"stardust\""));
}

#[tokio::test]
#[ignore = "necesita OpenCode instalado"]
async fn the_real_program_tells_when_a_subagent_works() {
    let mark = format!("95{}", std::process::id());
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, request) = prepare_real(dir.path(), &mark).await;
    let settings =
        r#"{"providers":{"openai":{"settings":{"baseURL":"http://127.0.0.1:8080/v1"}}}}"#;
    fs::write(request.worktree.join("opencode.json"), settings).unwrap();

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        for (text, failed) in [("SUBAGENTE", false), ("SUBAGENTE ROTO", true)] {
            let events = talk.say(text).await;
            let began = events.iter().position(|e| matches!(e, SessionEvent::Step { .. }));
            let done = events.iter().position(
                |e| matches!(e, SessionEvent::StepEnded { failed: f, .. } if *f == failed),
            );
            let (began, done) = (began.unwrap(), done.unwrap_or_else(|| panic!("{events:?}")));
            assert!(began < done, "{events:?}");
            let said = |event: &SessionEvent| matches!(event, SessionEvent::Text(_));
            assert!(failed || events[began..done].iter().any(said), "{events:?}");
            assert!(events[done..].iter().any(said), "{events:?}");
            assert_eq!(ended(events.last()).1, "");
        }

        let events = talk.say("SUBAGENTE ANIDADO").await;
        let mut seen = vec![];
        for event in &events {
            let SessionEvent::Subagent { id, event } = event else { continue };
            seen.push((id.clone(), (**event).clone()));
        }
        let of = |wanted: &str| -> Vec<SessionEvent> {
            seen.iter().filter(|(id, _)| id == wanted).map(|(_, event)| event.clone()).collect()
        };
        let child = of(&seen[0].0);
        assert_eq!(
            child[..2],
            [SessionEvent::Asked("TAREA-MEDIA".into()), answer("Miro la carpeta.")]
        );
        let nested = child.iter().find_map(|event| match event {
            SessionEvent::Step { id, tool, .. } if tool == "subagent" => Some(id.clone()),
            _ => None,
        });
        let nested = nested.unwrap_or_else(|| panic!("{events:?}"));
        assert_eq!(of(&nested), [SessionEvent::Asked("TAREA-HIJA".into()), answer("hija hecha")]);
        assert!(child.contains(&SessionEvent::StepEnded { id: nested, failed: false }));

        talk.input.send(Input::Message("SUBAGENTE LARGO".into())).await.unwrap();
        while !matches!(talk.hear().await, SessionEvent::Step { .. }) {}
        while alive(&mark) == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        talk.input.send(Input::Interrupt).await.unwrap();
        let stopped = talk.rest().await;
        assert!(!stopped.iter().any(|e| matches!(e, SessionEvent::StepEnded { .. })));
        assert_eq!(ended(stopped.last()).1, Failure::from(Problem::Stopped).raw());
        assert_eq!(alive(&mark), 0);
        assert_eq!(talk.say("sigo").await[0], answer("OK sigo"));
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
}

#[tokio::test]
#[ignore = "necesita OpenCode instalado"]
async fn the_real_program_runs_commands() {
    let mark = format!("97{}", std::process::id());
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, mut request) = prepare_real(dir.path(), &mark).await;
    let project = request.worktree.clone();
    let write = |path: &str, text: &str| {
        let path = project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let settings =
        r#"{"providers":{"openai":{"settings":{"baseURL":"http://127.0.0.1:8080/v1"}}}}"#;
    write("opencode.json", settings);
    write(".opencode/command/mio.md", "---\ndescription: Mío\n---\nPLANTILLA $1, $2");
    write(".opencode/command/concha.md", "SHELL !`echo $((40 + 2)); pwd` $ARGUMENTS");
    write(".opencode/command/reparte.md", "SUBAGENTE $ARGUMENTS");
    write(".opencode/command/espera.md", "LENTO");
    write(".opencode/command/gasta.md", "CUOTA");
    write(".claude/skills/clau/SKILL.md", "---\nname: clau\n---\nCUERPO");
    let asked = || -> Vec<(String, u64, String)> {
        let all = fs::read_to_string(project.join("pedidos")).unwrap_or_default();
        all.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    };
    let last = || asked().pop().unwrap();

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        let first = talk.say("/mio 'ana maria' b c").await;
        let id = started(&first).unwrap_or_else(|| panic!("{first:?}")).to_owned();
        assert_eq!(first[1], answer("OK PLANTILLA ana maria, b c"));
        assert_eq!(ended(first.last()).1, "");
        assert!(last().2.starts_with("You work in an isolated Stardust worktree"), "{:?}", last());
        let all = ["/compact", "/clau", "/concha", "/espera", "/gasta", "/mio", "/reparte"];
        assert_eq!(talk.offered, all);

        assert!(matches!(talk.say("/concha x").await[0], SessionEvent::Text(_)));
        let expected = format!("SHELL 42\n{}\n x", project.display());
        assert_eq!(last().2.trim(), expected);

        talk.say("/clau con esto").await;
        let skill = last().2;
        assert!(skill.starts_with("<skill_content name=\"clau\">\n# Skill: clau\n\nCUERPO\n"));
        assert!(skill.trim().ends_with("</skill_content>\n\n/clau con esto"), "{skill}");

        let shared = talk.say("/reparte y").await;
        let said = |event: &SessionEvent| matches!(event, SessionEvent::Text(t) if t.contains("background-result"));
        assert!(shared.iter().any(said), "{shared:?}");
        assert!(asked().iter().any(|(_, _, text)| text.contains("hija hecha")));
        assert!(ended(shared.last()).0 > Some(0.));

        let spent = talk.say("/gasta").await;
        assert_eq!(ended(spent.last()).1, "You exceeded your current quota (429)");
        drop(talk);
        id
    };
    let (result, id) = tokio::join!(run, talking);
    result.unwrap();

    request.resume = Some(id);
    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        assert_eq!(talk.say("/mio a b").await[0], answer("OK PLANTILLA a, b"));
        assert!(last().1 > 4);

        talk.input.send(Input::Message("/espera".into())).await.unwrap();
        let started = async {
            while alive(&mark) == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), started).await.expect("no empieza");
        talk.input.send(Input::Interrupt).await.unwrap();
        let stopped = talk.rest().await;
        assert!(
            matches!(stopped.last(), Some(SessionEvent::TurnEnded { error: Some(e), .. }) if *e == Problem::Stopped.into())
        );
        assert_eq!(alive(&mark), 0);

        let compacted = talk.say("/compact").await;
        assert_eq!((compacted.len(), ended(compacted.last()).1), (2, String::new()));
        assert_eq!(talk.say("sigo").await[0], answer("OK sigo"));
        assert!(last().1 <= 3, "{:?}", last());
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
}

#[tokio::test]
async fn images_go_as_arguments_and_the_rest_as_paths() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, request) = prepare(dir.path(), AGENT, "a").await;
    let project = request.worktree.clone();
    let (image, note) = (project.join("una foto.png"), project.join("nota.txt"));
    fs::write(&image, PNG).unwrap();
    fs::write(&note, "NOTA").unwrap();
    let own = project.join(".opencode/command");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("saluda.md"), "hola $1").unwrap();
    let last = || {
        let args = fs::read_to_string(project.join("args")).unwrap();
        args.lines().last().unwrap().to_owned()
    };
    let native = format!("--file={}", image.display());

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        assert_eq!(talk.show("uno", &[&image]).await[1], answer("uno,"));
        assert!(last().ends_with(&native), "{}", last());
        let both = talk.show("dos", &[&image, &note]).await;
        assert_eq!(both[0], answer(&format!("uno,- {},", note.display())));
        assert!(last().contains("--continue") && last().ends_with(&native), "{}", last());
        talk.show("", &[&image]).await;
        assert!(last().ends_with(&native), "{}", last());
        let greeted = talk.show("/saluda ana", &[&image]).await;
        assert!(matches!(&greeted[0], SessionEvent::Text(t) if t.ends_with("hola ana,")));
        assert!(last().ends_with(&native), "{}", last());
        let compacted = talk.show("/compact", &[&image]).await;
        assert_eq!((compacted.len(), ended(compacted.last()).1), (2, String::new()));
        assert!(!last().contains("--file"), "{}", last());
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
}

#[tokio::test]
#[ignore = "necesita OpenCode instalado"]
async fn the_real_program_shows_images_to_the_model() {
    let mark = format!("96{}", std::process::id());
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (tools, mut request) = prepare_real(dir.path(), &mark).await;
    let project = request.worktree.clone();
    fs::create_dir(&request.attachments).unwrap();
    let write = |name: &str, content: &[u8]| {
        let path = request.attachments.join(name);
        fs::write(&path, content).unwrap();
        path
    };
    let (image, broken) = (write("una foto.png", PNG), write("rota.png", &PNG[..30]));
    let (note, pdf) = (write("nota.txt", b"NOTA-LEIDA"), write("doc.pdf", b"%PDF-1.4 HOJA"));
    let false_image = write("falsa.png", b"FALSA-LEIDA");
    let settings = r#"{"providers":{"openai":{"settings":{"baseURL":"http://127.0.0.1:8080/v1"},
        "models":{"ciego":{"capabilities":{"tools":true,"input":["text"],"output":["text"]}}}}}}"#;
    fs::write(project.join("opencode.json"), settings).unwrap();
    let last = || {
        let all = fs::read_to_string(project.join("pedidos")).unwrap();
        let (_, _, text): (String, u64, String) =
            serde_json::from_str(all.lines().last().unwrap()).unwrap();
        text
    };
    let seen = "[input_image image/png]";

    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        let bad = talk.show("nada", &[&broken]).await;
        assert_eq!((bad.len(), started(&bad)), (1, None));
        assert_eq!(ended(bad.last()).1, "Image could not be decoded: rota.png");

        let first = talk.show("mira", &[&image]).await;
        let id = started(&first).unwrap_or_else(|| panic!("{first:?}")).to_owned();
        assert_eq!(ended(first.last()).1, "");
        assert!(last().starts_with("You work in an isolated Stardust worktree"), "{}", last());
        assert!(last().contains("mira") && last().ends_with(seen), "{}", last());

        for path in [&note, &pdf, &false_image] {
            talk.show("LEE", &[path]).await;
            assert!(last().contains(&format!("- {}\n", path.display())), "{}", last());
        }
        let read = fs::read_to_string(project.join("leidos")).unwrap();
        for expected in ["NOTA-LEIDA", "data:application/pdf;base64,", "FALSA-LEIDA"] {
            assert!(read.contains(expected), "{expected}: {read}");
        }

        talk.input.send(Input::Message(showing("LENTO", &[&image]))).await.unwrap();
        let working = async {
            while alive(&mark) == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), working).await.expect("no empieza");
        talk.input.send(Input::Interrupt).await.unwrap();
        talk.rest().await;
        talk.show("", &[&image]).await;
        assert!(last().ends_with(seen), "{}", last());
        drop(talk);
        id
    };
    let (result, id) = tokio::join!(run, talking);
    result.unwrap();

    request.resume = Some(id);
    let (run, mut talk) = open(&tools, &request);
    let talking = async {
        talk.show("otra vez", &[&image]).await;
        assert!(last().starts_with("otra vez") && last().ends_with(seen), "{}", last());
        talk.input
            .send(Input::Engine(Engine::new(Backend::Opencode, Some("openai/ciego"))))
            .await
            .unwrap();
        talk.show("y ahora", &[&image]).await;
        assert!(last().contains("this model does not support image input"), "{}", last());
        drop(talk);
    };
    let (result, ()) = tokio::join!(run, talking);
    result.unwrap();
}
