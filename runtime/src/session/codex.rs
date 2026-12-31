use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Attachment, Engine, Failure, PermissionDecision, PermissionMode, Spent};
use stardust_system::files::peek;
use stardust_texts::t;

use super::{
    MAX_ERROR, Place, Provider, SessionEvent, offered,
    transcript::{self, Transcript},
    valid_id, with_paths,
};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub(crate) mod app_server;
mod skills;

use app_server::{AppServer, AppUpdate, Reviewer};

pub const READY: bool = true;

const MAX_IMAGE: u64 = 20 << 20;
const MAX_MODELS: u64 = 8 << 20;
const MAX_FOLLOWED: usize = 200;
const SESSIONS: &str = ".codex/sessions";
const BAD_IMAGE: &str = "Invalid image in your last message";
#[cfg(unix)]
const WITHOUT_COMMAS: &str = r#"n=0
tmp="${TMPDIR:-/tmp}"
for arg do
  shift
  case $arg in
    --image=*,*)
      n=$((n + 1))
      ln -s "${arg#--image=}" "$tmp/adjunto-$n" && arg="--image=$tmp/adjunto-$n";;
  esac
  set -- "$@" "$arg"
done
exec "$0" "$@""#;

#[cfg(windows)]
const WITHOUT_COMMAS: &str = r#"$exe = $args[0]
$rest = @()
$n = 0
for ($i = 1; $i -lt $args.Length; $i++) {
    $arg = $args[$i]
    if ($arg -like '--image=*,*') {
        $n++
        $src = $arg.Substring(8)
        $ext = [System.IO.Path]::GetExtension($src)
        $dst = Join-Path $env:TEMP ("adjunto-$n$ext")
        Copy-Item -LiteralPath $src -Destination $dst -Force
        $arg = "--image=$dst"
    }
    $rest += $arg
}
& $exe @rest
exit $LASTEXITCODE"#;

#[derive(Default)]
pub struct Codex {
    open: HashSet<String>,
    agents: VecDeque<(String, String)>,
    known_ends: usize,
    counted: RefCell<Option<u64>>,
    process: RefCell<String>,
    sessions: RefCell<PathBuf>,
    followed: Vec<Followed>,
    project: RefCell<Option<PathBuf>>,
    shown: RefCell<Option<(PathBuf, String)>>,
    app_server: RefCell<Option<AppServer>>,
}

struct Followed {
    thread: String,
    id: String,
    transcript: Option<Transcript>,
}

impl Provider for Codex {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(SESSIONS, SESSIONS)]
    }

    fn stays(&self, mode: PermissionMode) -> bool {
        mode.asks()
    }

    fn takes(&self, file: &Attachment) -> bool {
        file.path.to_str().is_some() && is_image(&file.path)
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        mode: PermissionMode,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, mode, &place.told, "")?;
        if mode.asks() {
            let reviewer = match mode {
                PermissionMode::Automatic => Reviewer::Guardian,
                _ => Reviewer::User,
            };
            let mut server =
                AppServer::new(engine.model.as_deref(), engine.effort.as_deref(), resume, reviewer);
            server.cwd = place.path.clone();
            self.app_server.replace(Some(server));
            self.project.replace(Some(place.path.clone()));
            self.sessions.replace(place.state.join(SESSIONS));
            return Ok(launch);
        }
        self.app_server.replace(None);
        launch.args.retain(|arg| arg != "--ephemeral");
        let stdin = launch.args.len() - 1;
        let images = place.files.iter().map(|file| format!("--image={}", file.path.display()));
        if resume.is_none() {
            self.counted.replace(Some(0));
        }
        let resume = resume.into_iter().flat_map(|id| ["resume".into(), id.into()]);
        launch.args.splice(stdin..stdin, images.chain(resume));
        if place.files.iter().any(|file| file.path.as_os_str().as_encoded_bytes().contains(&b',')) {
            launch.script = Some(WITHOUT_COMMAS);
        }
        let account = launch.account.as_ref().filter(|_| !place.files.is_empty());
        let models = account.map(|account| account.source.join("models_cache.json"));
        self.shown.replace(models.zip(engine.model.clone()));
        self.project.replace(Some(place.path.clone()));
        self.sessions.replace(place.state.join(SESSIONS));
        self.process.replace(format!("-{}", UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis())));
        Ok(launch)
    }

    fn message(&mut self, text: &str, files: &[Attachment]) -> String {
        if let Some(server) = self.app_server.get_mut() {
            let body = if text.trim().is_empty() && files.is_empty() { "" } else { text };
            server.prompt(body, files);
            return server.output();
        }
        if text.trim().is_empty() { with_paths("", files.iter()) } else { text.into() }
    }

    fn interrupt(&mut self) -> Option<String> {
        self.app_server.get_mut().as_mut()?.interrupt()
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> String {
        if let Some(server) = self.app_server.get_mut() {
            server.decide(id, decision);
            return server.output();
        }
        String::new()
    }

    fn deny_pending(&mut self) -> String {
        if let Some(server) = self.app_server.get_mut() {
            server.deny_all_pending();
            return server.output();
        }
        String::new()
    }

    fn reply(&mut self) -> String {
        self.app_server.get_mut().as_mut().map(AppServer::output).unwrap_or_default()
    }

    fn busy(&self) -> bool {
        self.app_server.borrow().as_ref().is_some_and(AppServer::busy)
    }

    fn broken(&self) -> bool {
        self.app_server.borrow().as_ref().is_some_and(AppServer::broken)
    }

    fn shows_subagents(&self) -> bool {
        true
    }

    fn following(&self) -> bool {
        !self.followed.is_empty()
    }

    fn follow(&mut self) -> Vec<SessionEvent> {
        let (mut events, mut at) = (vec![], 0);
        while let Some(followed) = self.followed.get_mut(at) {
            at += 1;
            if followed.transcript.is_none() {
                followed.transcript = find(&self.sessions.borrow(), &followed.thread);
            }
            let news = followed.transcript.as_mut().map(Transcript::news).unwrap_or_default();
            let (thread, id) = (followed.thread.clone(), followed.id.clone());
            for line in news {
                let payload = &line["payload"];
                match payload["type"].as_str() {
                    Some("item_completed") if payload["thread_id"] == thread => {
                        let done = self.done(&payload["item"]).into_iter();
                        events.extend(done.map(|event| event.inside(&id)));
                    }
                    Some(end @ ("task_complete" | "turn_aborted")) => {
                        if let Some(id) = self.leaves(&thread) {
                            self.known_ends += 1;
                            let failed = end == "turn_aborted";
                            events.push(SessionEvent::StepEnded { id, failed });
                        }
                    }
                    _ => {}
                }
            }
        }
        events
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        if let Some(server) = self.app_server.get_mut() {
            let mut out = vec![];
            for update in server.receive(event) {
                match update {
                    AppUpdate::Started(id) => {
                        out.push(SessionEvent::Started { id });
                        if let Some(project) = self.project.get_mut().take() {
                            out.push(skills(&project));
                        }
                    }
                    AppUpdate::Text { text, new } => {
                        out.push(SessionEvent::Text(if new {
                            format!("\n\n{text}")
                        } else {
                            text
                        }));
                    }
                    AppUpdate::ToolStarted { id, tool, detail } => {
                        out.push(SessionEvent::Step { id, tool, detail });
                    }
                    AppUpdate::ToolEnded { id, failed, .. } => {
                        out.push(SessionEvent::StepEnded { id, failed });
                    }
                    AppUpdate::PermissionRequest { id, tool, detail, allow_session } => {
                        out.push(SessionEvent::PermissionRequest {
                            id,
                            tool,
                            detail,
                            allow_session,
                        });
                    }
                    AppUpdate::Usage(_) => {}
                    AppUpdate::TurnEnded { spent, error } => {
                        out.push(SessionEvent::TurnEnded { spent, error });
                    }
                }
            }
            return out;
        }
        let events = self.translate(event);
        if !events.iter().any(SessionEvent::ends) {
            return events;
        }
        self.follow().into_iter().chain(events).collect()
    }

    fn lost(&self, error: &str) -> bool {
        error.contains(BAD_IMAGE)
            || error.contains("thread/resume failed")
                && ["no rollout found", "failed to read session metadata"]
                    .iter()
                    .any(|reason| error.contains(reason))
    }
}

impl Codex {
    fn translate(&mut self, event: &Value) -> Vec<SessionEvent> {
        let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
        let ended = |tokens, error| {
            vec![SessionEvent::TurnEnded { spent: Spent { tokens, cost_usd: None }, error }]
        };
        let item = &event["item"];
        match event["type"].as_str() {
            Some("thread.started") => {
                self.open.clear();
                self.agents.clear();
                self.followed.clear();
                self.known_ends = 0;
                let started = SessionEvent::Started { id: string(&event["thread_id"], 200) };
                let project = self.project.get_mut().take();
                [started].into_iter().chain(project.map(|project| skills(&project))).collect()
            }
            Some("item.started") => self.step(item).into_iter().collect(),
            Some("item.completed") => match item["type"].as_str() {
                Some("collab_tool_call" | "sub_agent_activity") => self.agents(item),
                Some("agent_message") => paragraph(&item["text"]),
                Some("error") if item["severity"] != "warning" => paragraph(&item["message"]),
                _ => {
                    let mut events: Vec<_> = self.step(item).into_iter().collect();
                    let id = self.id(item);
                    if self.open.remove(&id) {
                        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                        events.push(SessionEvent::StepEnded { id, failed });
                    }
                    events
                }
            },
            Some("turn.completed") => {
                let shown = self.shown.get_mut().take();
                let blind = shown.filter(|(models, model)| is_blind(models, model));
                let unseen = blind.map(|(_, model)| t!(daemon.images_unseen, model = model));
                let unseen = unseen.map(|text| SessionEvent::Text(format!("\n\n{text}")));
                let total = Some(engines::codex_tokens(&event["usage"])).filter(|total| *total > 0);
                let before = std::mem::replace(self.counted.get_mut(), total);
                let tokens = total.zip(before).map(|(total, before)| total.saturating_sub(before));
                unseen.into_iter().chain(ended(tokens, None)).collect()
            }
            Some("turn.failed") => {
                let reason = event["error"]["message"].as_str().unwrap_or("?");
                ended(None, Some(Failure::other(text::truncate(text::clean(reason), MAX_ERROR))))
            }
            _ => vec![],
        }
    }

    pub(crate) fn agents(&mut self, item: &Value) -> Vec<SessionEvent> {
        let mut events: Vec<_> = self.step(item).into_iter().collect();
        let id = self.id(item);
        let finished = item["kind"].as_str().and_then(finished);
        if finished.is_some() {
            events.extend(self.follow());
        }
        let mut ended = |id, failed| events.push(SessionEvent::StepEnded { id, failed });
        if self.open.remove(&id) {
            match item["receiver_thread_ids"][0].as_str() {
                Some(thread) if item["status"] != "failed" => {
                    let thread = text::one_line(thread, 100);
                    self.agents.push_back((thread.clone(), id.clone()));
                    self.attend(thread, id);
                }
                _ => ended(id, true),
            }
        }
        if let Some(failed) = finished {
            if self.known_ends > 0 {
                self.known_ends -= 1;
            } else if let Some((_, id)) = self.agents.pop_front() {
                ended(id, failed);
            }
        }
        for (thread, state) in item["agents_states"].as_object().into_iter().flatten() {
            if let Some(failed) = state["status"].as_str().and_then(self::finished)
                && let Some(id) = self.leaves(thread)
            {
                ended(id, failed);
            }
        }
        events
    }

    fn leaves(&mut self, thread: &str) -> Option<String> {
        let at = self.agents.iter().position(|(agent, _)| agent == thread)?;
        self.agents.remove(at).map(|(_, id)| id)
    }

    fn attend(&mut self, thread: String, id: String) {
        let new = !self.followed.iter().any(|followed| followed.thread == thread);
        if new && valid_id(&thread) && self.followed.len() < MAX_FOLLOWED {
            self.followed.push(Followed { thread, id, transcript: None });
        }
    }

    fn done(&mut self, item: &Value) -> Vec<SessionEvent> {
        let said = || {
            let parts = item["content"].as_array().into_iter().flatten();
            parts.filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n\n").into()
        };
        let changed = || item["changes"].as_object().and_then(|all| all.keys().next().cloned());
        let (tool, detail) = match item["type"].as_str() {
            Some("AgentMessage") => return paragraph(&said()),
            Some("UserMessage") => {
                let asked = text::reveal(said().as_str().unwrap_or_default().trim());
                return vec![SessionEvent::Asked(asked)];
            }
            Some("SubAgentActivity") => return self.nested(item),
            Some("CommandExecution") => ("Bash", command(&item["command"])),
            Some("FileChange") => ("Edit", changed().into()),
            Some("McpToolCall") => ("MCP", item["tool"].clone()),
            Some("WebSearch") => ("WebSearch", item["query"].clone()),
            _ => return vec![],
        };
        let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
        let detail = if detail.is_null() { String::new() } else { engines::detail(&detail) };
        let step = SessionEvent::Step { id: id.clone(), tool: tool.into(), detail };
        vec![step, SessionEvent::StepEnded { id, failed }]
    }

    fn nested(&mut self, item: &Value) -> Vec<SessionEvent> {
        let Some(thread) = item["agent_thread_id"].as_str() else { return vec![] };
        let id = text::one_line(thread, 100);
        let kind = item["kind"].as_str().unwrap_or_default();
        if kind == "started" {
            self.attend(id.clone(), id.clone());
            let name = item["agent_path"].as_str().and_then(|path| path.rsplit('/').next());
            let detail = text::one_line(name.unwrap_or_default(), 100);
            return vec![SessionEvent::Step { id, tool: "Agent".into(), detail }];
        }
        let ended = |failed| SessionEvent::StepEnded { id, failed };
        finished(kind).map(ended).into_iter().collect()
    }

    fn id(&self, item: &Value) -> String {
        let id = item["id"].as_str().unwrap_or_default();
        match item["type"].as_str() {
            Some("collab_tool_call") => {
                text::one_line(&format!("{id}{}", self.process.borrow()), 100)
            }
            _ => text::one_line(id, 100),
        }
    }

    fn step(&mut self, item: &Value) -> Option<SessionEvent> {
        let (tool, input) = match item["type"].as_str()? {
            "command_execution" => ("Bash", &item["command"]),
            "file_change" => ("Edit", &item["changes"][0]["path"]),
            "mcp_tool_call" => ("MCP", &item["tool"]),
            "collab_tool_call" if item["tool"] == "spawn_agent" => ("Agent", &item["prompt"]),
            "web_search" => ("WebSearch", &item["query"]),
            _ => return None,
        };
        let id = self.id(item);
        let new = self.open.insert(id.clone());
        let detail = if input.is_null() { String::new() } else { engines::detail(input) };
        new.then(|| SessionEvent::Step { id, tool: tool.into(), detail })
    }
}

fn finished(state: &str) -> Option<bool> {
    match state {
        "completed" | "shutdown" => Some(false),
        "errored" | "failed" | "interrupted" | "not_found" => Some(true),
        _ => None,
    }
}

fn command(command: &Value) -> Value {
    let Some(all) = command.as_array() else { return command.clone() };
    let all: Vec<_> = all.iter().filter_map(Value::as_str).collect();
    match all[..] {
        [_, flags, script] if flags.starts_with('-') && flags.ends_with('c') => script.into(),
        _ => all.join(" ").into(),
    }
}

fn find(sessions: &Path, thread: &str) -> Option<Transcript> {
    let end = format!("-{thread}.jsonl");
    let mut folders = vec![(sessions.to_owned(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        for name in transcript::list(&folder) {
            let path = folder.join(&name);
            if name.ends_with(&end) {
                return Some(Transcript::new(sessions, path));
            }
            if depth < 3 && name.bytes().all(|b| b.is_ascii_digit()) {
                folders.push((path, depth + 1));
            }
        }
    }
    None
}

fn open(path: &Path, max: u64) -> Option<File> {
    let file = peek(path, false).ok()?;
    file.metadata().is_ok_and(|meta| meta.is_file() && meta.len() <= max).then_some(file)
}

fn is_image(path: &Path) -> bool {
    let mut start = vec![];
    let read = open(path, MAX_IMAGE).map(|file| file.take(12).read_to_end(&mut start));
    let marks: [&[u8]; 4] = [b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF87a", b"GIF89a"];
    matches!(read, Some(Ok(_)))
        && (marks.iter().any(|mark| start.starts_with(mark))
            || start.starts_with(b"RIFF") && start.ends_with(b"WEBP"))
}

fn is_blind(models: &Path, model: &str) -> bool {
    let mut all = vec![];
    let read = open(models, MAX_MODELS).map(|file| file.take(MAX_MODELS).read_to_end(&mut all));
    let all: Value = match read {
        Some(Ok(_)) => serde_json::from_slice(&all).unwrap_or_default(),
        _ => return false,
    };
    let mut known = all["models"].as_array().into_iter().flatten();
    let known = known.find(|known| known["slug"] == model);
    known
        .and_then(|known| known["input_modalities"].as_array())
        .is_some_and(|kinds| kinds.iter().all(|kind| kind != "image"))
}

fn skills(project: &Path) -> SessionEvent {
    let all = skills::read(project);
    let all = all.iter().map(|skill| (&skill.name[..], Some(&skill.description[..])));
    SessionEvent::Commands(offered('$', all))
}

fn paragraph(text: &Value) -> Vec<SessionEvent> {
    let text = text::reveal(text.as_str().unwrap_or_default().trim());
    if text.is_empty() { vec![] } else { vec![SessionEvent::Text(format!("\n\n{text}"))] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(lines: &str) -> Vec<SessionEvent> {
        let mut codex = Codex::default();
        lines.lines().flat_map(|l| codex.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn step(id: &str, tool: &str, detail: &str) -> SessionEvent {
        SessionEvent::Step { id: id.into(), tool: tool.into(), detail: detail.into() }
    }

    #[test]
    fn subagents_work_until_codex_says_they_are_done() {
        let spawn = |phase: &str, id: &str, thread: &str, status: &str| {
            format!(
                r#"{{"type":"item.{phase}","item":{{"id":"{id}","type":"collab_tool_call","tool":"spawn_agent","receiver_thread_ids":["{thread}"],"prompt":null,"agents_states":{{}},"status":"{status}"}}}}"#
            )
        };
        let done = |phase: &str| {
            format!(
                r#"{{"type":"item.{phase}","item":{{"id":"item_9","type":"sub_agent_activity","kind":"completed"}}}}"#
            )
        };
        let wait = r#"{"type":"item.completed","item":{"id":"item_8","type":"collab_tool_call","tool":"wait","receiver_thread_ids":["t3"],"agents_states":{"t2":{"status":"running"},"t3":{"status":"errored"}},"status":"completed"}}"#;
        let lines = [
            spawn("started", "a", "t1", "in_progress"),
            spawn("completed", "a", "t1", "completed"),
            spawn("started", "b", "t2", "in_progress"),
            spawn("completed", "b", "t2", "completed"),
            spawn("completed", "c", "t3", "completed"),
            spawn("completed", "d", "", "failed"),
            wait.into(),
            done("started"),
            done("completed"),
        ];
        let ended = |id: &str, failed| SessionEvent::StepEnded { id: id.into(), failed };
        assert_eq!(
            replay(&lines.join("\n")),
            [
                step("a", "Agent", ""),
                step("b", "Agent", ""),
                step("c", "Agent", ""),
                step("d", "Agent", ""),
                ended("d", true),
                ended("c", true),
                ended("a", false),
            ]
        );
    }

    #[test]
    fn what_a_subagent_does_is_read_from_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("2026/12/25");
        std::fs::create_dir_all(&day).unwrap();
        let mut codex = Codex::default();
        codex.sessions.replace(dir.path().into());
        codex.process.replace("-7".into());
        let threads = [
            ("01a2adf4-c72f-7bd3-ab8a-46d4d0fd113a", "subtarea"),
            ("01a2adf4-c89f-7381-8dc1-0fdc2fdfdcdf", "nieta"),
        ];
        let files = [
            include_str!("../../tests/fixtures/sessions/codex/subagents/subtarea.jsonl"),
            include_str!("../../tests/fixtures/sessions/codex/subagents/nieta.jsonl"),
        ];
        let stdout = include_str!("../../tests/fixtures/sessions/codex/subagents/stdout.jsonl");
        let mut events = vec![];
        for (n, line) in stdout.lines().enumerate() {
            if n == 5 {
                assert!(codex.following());
                for ((thread, _), text) in threads.iter().zip(files) {
                    let name = format!("rollout-2026-12-25T17-07-09-{thread}.jsonl");
                    std::fs::write(day.join(name), text).unwrap();
                }
            }
            events.extend(codex.parse(&serde_json::from_str(line).unwrap()));
        }
        let (own, inside): (Vec<_>, Vec<_>) =
            events.into_iter().partition(|e| !matches!(e, SessionEvent::Subagent { .. }));
        let text = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        let ended = |id: &str, failed| SessionEvent::StepEnded { id: id.into(), failed };
        assert_eq!(
            own[1..],
            [
                text("Voy a repartir."),
                step("item_1-7", "Agent", ""),
                ended("item_1-7", false),
                text("vale")
            ]
        );
        let of = |wanted: &str| -> Vec<_> {
            let mine = inside.iter().filter_map(|event| match event {
                SessionEvent::Subagent { id, event } if id == wanted => Some((**event).clone()),
                _ => None,
            });
            mine.collect()
        };
        let nested = threads[1].0;
        let did = of("item_1-7");
        let SessionEvent::Step { id: ran, .. } = &did[1] else { panic!("{did:?}") };
        let SessionEvent::Step { id: edited, .. } = &did[3] else { panic!("{did:?}") };
        assert_eq!(
            did,
            [
                text("Miro la carpeta."),
                step(ran, "Bash", "exit 3"),
                ended(ran, true),
                step(edited, "Edit", "/s/w/nuevo.txt"),
                ended(edited, false),
                step(nested, "Agent", "nieta"),
                ended(nested, false),
                text("Informe final."),
            ]
        );
        assert!(matches!(&of(nested)[2], SessionEvent::Text(said) if said.ends_with("nieta.")));
        assert!(codex.follow().is_empty());
    }

    #[test]
    fn translates_turns() {
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-command.jsonl"));
        assert!(matches!(&events[0], SessionEvent::Started { id } if super::super::valid_id(id)));
        assert_eq!(
            events[1..],
            [
                SessionEvent::Text("\n\nVoy a mirar".into()),
                step("item_2", "Bash", "/bin/sh -lc 'ls /nada'"),
                SessionEvent::StepEnded { id: "item_2".into(), failed: true },
                SessionEvent::Text("\n\nrespuesta a cmd:ls_/nada".into()),
                SessionEvent::TurnEnded { spent: Spent::default(), error: None },
            ]
        );
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-patch.jsonl"));
        assert_eq!(
            events[1..3],
            [
                step("item_1", "Edit", "/worktree/nuevo.txt"),
                SessionEvent::StepEnded { id: "item_1".into(), failed: false },
            ]
        );
    }

    #[test]
    fn steps_start_once_and_text_is_clean() {
        let events = replay(
            r#"{"type":"item.completed","item":{"id":"i","type":"web_search","query":"q"}}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"a"}}
{"type":"thread.started","thread_id":"t"}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"b"}}
{"type":"item.completed","item":{"id":"k","type":"reasoning","text":"pienso"}}
{"type":"item.completed","item":{"id":"l","type":"agent_message","text":"ho\u202ela"}}"#,
        );
        assert_eq!(
            events,
            [
                step("i", "WebSearch", "q"),
                SessionEvent::StepEnded { id: "i".into(), failed: false },
                step("j", "Bash", "a"),
                SessionEvent::Started { id: "t".into() },
                step("j", "Bash", "b"),
                SessionEvent::Text("\n\nho‹U+202E›la".into()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_real_images_go_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = dir.path().join(name);
            Attachment { name: name.into(), path, bytes: 0 }
        };
        let takes = |name: &str, content: &[u8]| {
            std::fs::write(file(name).path, content).unwrap();
            Codex::default().takes(&file(name))
        };
        let png = b"\x89PNG\r\n\x1a\n";
        for (name, content) in [
            ("a, b ñ.png", &png[..]),
            ("sin", png),
            ("jpeg.png", b"\xff\xd8\xff\xe0"),
            ("a.gif", b"GIF89a"),
            ("a.webp", b"RIFF\0\0\0\0WEBPVP8 "),
        ] {
            assert!(takes(name, content), "{name}");
        }
        for (name, content) in [
            ("texto.png", &b"hola"[..]),
            ("vacia.png", b""),
            ("a.pdf", b"%PDF-1.4"),
            ("a.bmp", b"BM"),
            ("audio.webp", b"RIFF\0\0\0\0WAVE"),
        ] {
            assert!(!takes(name, content), "{name}");
        }
        takes("grande.png", png);
        let large = std::fs::OpenOptions::new().write(true).open(file("grande.png").path).unwrap();
        large.set_len(MAX_IMAGE + 1).unwrap();
        std::os::unix::fs::symlink(file("sin").path, file("enlace.png").path).unwrap();
        let queue = file("cola.png").path;
        assert!(std::process::Command::new("mkfifo").arg(queue).status().unwrap().success());
        for name in ["grande.png", "enlace.png", "cola.png", "borrada.png", "."] {
            assert!(!Codex::default().takes(&file(name)), "{name}");
        }
    }

    #[test]
    fn only_a_model_known_to_be_blind_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models_cache.json");
        let all = r#"{"models":[{"slug":"ciego","input_modalities":["text"]},
            {"slug":"ve","input_modalities":["text","image"]},{"slug":"antiguo"}]}"#;
        std::fs::write(&models, all).unwrap();
        assert!(is_blind(&models, "ciego"));
        assert!(!["ve", "antiguo", "otro"].iter().any(|model| is_blind(&models, model)));
        std::fs::write(&models, "roto").unwrap();
        assert!(!is_blind(&models, "ciego") && !is_blind(dir.path(), "ciego"));
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let codex = Codex::default();
        assert!(codex.lost("Invalid image in your last message. Please remove it and try again."));
        assert!(codex.lost(include_str!("../../tests/fixtures/sessions/codex/lost.txt")));
        assert!(codex.lost(
            "Error: thread/resume: thread/resume failed: failed to read thread: thread-store \
             internal error: failed to read session metadata /x.jsonl: rollout at /x.jsonl is \
             empty (code -32603)"
        ));
        let limit = replay(include_str!("../../tests/fixtures/sessions/codex/usage-limit.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(limit), .. }) = limit.last() else {
            panic!("{limit:?}");
        };
        let limit = &limit.raw();
        assert!(limit.contains("usage limit"));
        for other in [
            limit,
            "unexpected status 401 Unauthorized: fallo 401, url: http://127.0.0.1/v1/responses",
            "stream disconnected before completion: error sending request",
        ] {
            assert!(!codex.lost(other), "{other}");
        }
    }
}
