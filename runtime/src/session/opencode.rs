use std::{cell::RefCell, collections::HashMap, io::Read, path::Path};

use anyhow::{Context, Result};
use serde_json::Value;
use stardust_core::{
    Attachment, Engine, Failure, PermissionDecision, PermissionMode, Spent, ToolKind,
    protocol::AgentCommand,
};
use stardust_system::files::peek;
use stardust_texts::t;

use super::{MAX_ERROR, Place, Provider, SessionEvent, offered, with_paths};
use crate::{
    acp::{Client, Update},
    engines::{self, Launch, usd},
    sandbox::Tools,
    text,
    tool::tool_kind,
};

mod commands;

use commands::Prompt;

pub const READY: bool = true;

const OTHER: &str = "OpenCode ha empezado otra conversación";
const NOT_STARTED: &str = "Standalone server exited before reporting readiness";
const GONE: &str = "session not found";
const BAD_IMAGE: &str = "Image could not be decoded";
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "jfif", "gif", "webp"];
const MAX_IMAGE: u64 = 10 << 20;
const MAX_EARLY: usize = 100;
const ORDER: &str = ".config/opencode/stardust-orden";
pub(crate) const PLUGIN: (&str, &[u8]) =
    (".config/opencode/plugins/stardust.js", include_bytes!("opencode/plugin.js"));
#[cfg(unix)]
const WITH_ORDER: &str = r#"/bin/sh "$HOME/.config/opencode/stardust-orden" | "$0" "$@""#;

#[cfg(windows)]
const WITH_ORDER: &str = r#"$exe = $args[0]
$rest = if ($args.Length -gt 1) { $args[1..($args.Length - 1)] } else { @() }
$order = Join-Path $env:USERPROFILE '.config\opencode\stardust-orden'
& powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $order | & $exe @rest
exit $LASTEXITCODE"#;

#[derive(Default)]
pub struct Opencode {
    resume: RefCell<Option<String>>,
    turn: RefCell<Turn>,
    offered: RefCell<Option<Vec<AgentCommand>>>,
    spent: Spent,
    subagents: Subagents,
}

#[derive(Default)]
pub(crate) struct Subagents {
    watched: bool,
    working: Vec<Subagent>,
    done: HashMap<String, Done>,
    steps: HashMap<String, String>,
    early: HashMap<String, Vec<SessionEvent>>,
}

pub(crate) struct Subagent {
    step: String,
    child: String,
    since: u64,
    within: Option<String>,
}

#[derive(Clone, Copy)]
struct Done {
    at: u64,
    failed: bool,
}

impl Subagents {
    pub(crate) fn opened(&self, step: &str, part: &Value) -> Option<Subagent> {
        let state = &part["state"];
        let child = state["metadata"]["metadata"]["sessionID"].as_str()?;
        let subagent = tool_kind(part["tool"].as_str()?) == ToolKind::Subagent;
        (self.watched && subagent && state["status"] != "error").then(|| Subagent {
            step: step.into(),
            child: child.into(),
            since: state["time"]["start"].as_u64().unwrap_or_default(),
            within: None,
        })
    }

    pub(crate) fn began(&mut self, subagent: Subagent) -> Vec<SessionEvent> {
        let (child, step) = (subagent.child.clone(), subagent.step.clone());
        self.done.retain(|known, done| *known != child || done.at >= subagent.since);
        self.working.push(subagent);
        let early = self.early.remove(&child).unwrap_or_default().into_iter();
        let mut events: Vec<_> = early.map(|event| event.inside(&step)).collect();
        self.steps.insert(child.clone(), step);
        if let Some(done) = self.done.get(&child).copied() {
            events.extend(self.end(&child, done));
        }
        events
    }

    pub(crate) fn told(&mut self, told: &Value) -> Vec<SessionEvent> {
        if told == "watching" {
            self.watched = true;
        }
        if let Some(inside) = told["inside"].as_str() {
            return self.told_inside(inside, told);
        }
        let Some(child) = told["child"].as_str() else { return vec![] };
        let at = told["at"].as_u64().unwrap_or(u64::MAX);
        let done = Done { at, failed: told["status"] != "completed" };
        self.done.insert(child.into(), done);
        self.end(child, done)
    }

    fn told_inside(&mut self, inside: &str, told: &Value) -> Vec<SessionEvent> {
        let id = |name: &str| told[name].as_str().map(|id| text::one_line(id, 100));
        let event = if let Some(asked) = told["asked"].as_str() {
            if self.done.contains_key(inside) {
                self.steps.remove(inside);
            }
            SessionEvent::Asked(text::reveal(asked.trim()))
        } else if let Some(said) = told["text"].as_str().map(str::trim) {
            if said.is_empty() {
                return vec![];
            }
            SessionEvent::Text(format!("\n\n{}", text::reveal(said)))
        } else if let Some(id) = id("step") {
            let tool = text::one_line(told["tool"].as_str().unwrap_or("?"), 100);
            SessionEvent::Step { id, tool, detail: engines::detail(&told["input"]) }
        } else if let Some(id) = id("ended") {
            SessionEvent::StepEnded { id, failed: told["failed"] == true }
        } else if let (Some(step), Some(child)) = (id("opens"), told["child"].as_str()) {
            let since = told["at"].as_u64().unwrap_or_default();
            let (child, within) = (child.into(), Some(inside.into()));
            return self.began(Subagent { step, child, since, within });
        } else {
            return vec![];
        };
        self.place(inside, event)
    }

    fn place(&mut self, child: &str, event: SessionEvent) -> Vec<SessionEvent> {
        if let Some(step) = self.steps.get(child) {
            return vec![event.inside(step)];
        }
        if self.early.contains_key(child) || self.early.len() < MAX_EARLY {
            let early = self.early.entry(child.into()).or_default();
            if early.len() < MAX_EARLY {
                early.push(event);
            }
        }
        vec![]
    }

    fn end(&mut self, child: &str, Done { at, failed }: Done) -> Vec<SessionEvent> {
        let ended = self.working.extract_if(.., |one| one.child == child && one.since <= at);
        let ended: Vec<_> = ended.collect();
        let mut events = vec![];
        for Subagent { step, within, .. } in ended {
            let event = SessionEvent::StepEnded { id: step, failed };
            match within {
                Some(parent) => events.extend(self.place(&parent, event)),
                None => events.push(event),
            }
        }
        events
    }
}

#[derive(Default)]
enum Turn {
    #[default]
    Said,
    Expanded {
        said: String,
        text: String,
    },
    Compact(Box<Client>),
    Acp {
        client: Box<Client>,
        tokens: Option<u64>,
    },
}

fn compacts(text: &str) -> bool {
    text.split(char::is_whitespace).next() == Some("/compact")
}

impl Provider for Opencode {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".local/share/opencode/stardust", ".local/share/opencode/stardust")]
    }

    fn stays(&self, mode: PermissionMode) -> bool {
        mode == PermissionMode::Ask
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
        let compacts = compacts(&place.said);
        let expanded = commands::expand(&place.path, engine, &place.said).filter(|_| !compacts);
        let model = expanded.as_ref().and_then(|expanded| expanded.model.as_deref());
        let own = model.map(|model| Engine::new(engine.backend, Some(model)));
        let chosen_engine = own.as_ref().unwrap_or(engine);
        let mut launch = engines::launch(tools, chosen_engine, mode, &place.told, "")?;
        let (_, keys) = launch.files.pop().context("faltan las claves de OpenCode")?;
        launch.files.retain(|(name, _)| *name != ".config/opencode/opencode.json");
        launch
            .files
            .push((".config/opencode/opencode.json", engines::opencode_config(&keys, mode)?));
        launch.env.push(("OPENCODE_DB", "stardust/opencode.db".into()));
        *self.resume.borrow_mut() = resume.map(Into::into);
        *self.offered.borrow_mut() = Some(commands::offer(&place.path, engine));

        if mode == PermissionMode::Ask {
            let acp_model = match (&chosen_engine.model, &chosen_engine.effort) {
                (Some(m), Some(e)) => {
                    let base = m.split_once('#').map_or(m.as_str(), |(b, _)| b);
                    Some(format!("{base}/{e}"))
                }
                (Some(m), None) => Some(m.replace('#', "/")),
                (None, _) => None,
            };
            launch.args = ["acp", "--print-logs", "--log-level=error"].map(Into::into).into();
            let mut client = Client::new(acp_model.as_deref(), resume).with_auto_approve(false);
            client.cwd = place.path.clone();
            *self.turn.borrow_mut() = Turn::Acp { client: Box::new(client), tokens: None };
            return Ok(launch);
        }

        launch.args.retain(|arg| arg != "--archived");
        if resume.is_some() {
            launch.args.push("--continue".into());
        }
        launch.args.extend(place.files.iter().map(|f| format!("--file={}", f.path.display())));
        let said = place.said.clone();
        *self.turn.borrow_mut() = match expanded.map(|expanded| expanded.prompt) {
            _ if compacts => {
                let model = launch.args.iter().find_map(|arg| arg.strip_prefix("--model="));
                let model = model.map(|model| model.replace('#', "/"));
                launch.args = ["acp", "--print-logs", "--log-level=error"].map(Into::into).into();
                let mut client =
                    Client::new(model.as_deref(), resume).with_auto_approve(!mode.asks());
                client.cwd = place.path.clone();
                Turn::Compact(Box::new(client))
            }
            Some(Prompt::Text(text)) => Turn::Expanded { said, text },
            Some(Prompt::Shell(order)) => {
                launch.script = Some(WITH_ORDER);
                launch.files.push((ORDER, order.into()));
                Turn::Expanded { said, text: String::new() }
            }
            None => Turn::Said,
        };
        Ok(launch)
    }

    fn message(&mut self, text: &str, files: &[Attachment]) -> String {
        self.spent = Spent::default();
        self.subagents = Subagents::default();
        match self.turn.get_mut() {
            Turn::Said if text.trim().is_empty() => with_paths("", files.iter()),
            Turn::Said => text.into(),
            Turn::Expanded { said, text: expanded } => {
                text.strip_suffix(&said[..]).unwrap_or_default().to_owned() + expanded
            }
            Turn::Compact(client) => {
                client.prompt("/compact");
                client.output()
            }
            Turn::Acp { client, tokens } => {
                *tokens = None;
                client.attach(super::Message { text: text.into(), files: files.into() });
                client.output()
            }
        }
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> String {
        match self.turn.get_mut() {
            Turn::Acp { client, .. } | Turn::Compact(client) => {
                client.decide_permission(id, decision);
                client.output()
            }
            _ => String::new(),
        }
    }

    fn deny_pending(&mut self) -> String {
        match self.turn.get_mut() {
            Turn::Acp { client, .. } | Turn::Compact(client) => {
                client.deny_all_pending();
                client.output()
            }
            _ => String::new(),
        }
    }

    fn is_command(&self, text: &str, _known: Option<&[AgentCommand]>) -> bool {
        compacts(text)
    }

    fn answer(&self, text: &str, resuming: bool) -> Option<String> {
        (compacts(text) && !resuming).then(|| t!(daemon.nothing_to_compact).into())
    }

    fn reply(&mut self) -> String {
        match self.turn.get_mut() {
            Turn::Compact(client) | Turn::Acp { client, .. } => client.output(),
            _ => String::new(),
        }
    }

    fn busy(&self) -> bool {
        matches!(
            &*self.turn.borrow(),
            Turn::Compact(client) | Turn::Acp { client, .. } if client.busy()
        )
    }

    fn broken(&self) -> bool {
        matches!(
            &*self.turn.borrow(),
            Turn::Compact(client) | Turn::Acp { client, .. } if client.broken()
        )
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
        let part = &event["part"];
        let offered_cmds = self.offered.get_mut().take();
        let mut events: Vec<_> = offered_cmds.map(SessionEvent::Commands).into_iter().collect();
        match self.turn.get_mut() {
            Turn::Compact(client) => {
                events.extend(client.receive(event).into_iter().flat_map(compacted));
                return events;
            }
            Turn::Acp { client, tokens } => {
                for update in client.receive(event) {
                    match update {
                        Update::Started(id) => events.push(SessionEvent::Started { id }),
                        Update::Model(model) => {
                            events.push(SessionEvent::Model(text::one_line(&model, 100)));
                        }
                        Update::Text { text, new } => {
                            let text = text::reveal(&text);
                            events.push(SessionEvent::Text(if new {
                                format!("\n\n{text}")
                            } else {
                                text
                            }));
                        }
                        Update::Commands(all) => {
                            let all = all.iter().map(|(name, about)| (&name[..], about.as_deref()));
                            events.push(SessionEvent::Commands(offered('/', all)));
                        }
                        Update::Tool { id, name, input } => {
                            events.push(SessionEvent::Step {
                                id: text::one_line(&id, 100),
                                tool: text::one_line(&name, 100),
                                detail: engines::detail(&input),
                            });
                        }
                        Update::ToolEnded { id, failed, .. } => {
                            events.push(SessionEvent::StepEnded {
                                id: text::one_line(&id, 100),
                                failed,
                            });
                        }
                        Update::PermissionRequest { id, tool, detail, allow_session } => {
                            events.push(SessionEvent::PermissionRequest {
                                id,
                                tool,
                                detail,
                                allow_session,
                            });
                        }
                        Update::Usage(n) => *tokens = Some(n),
                        Update::Ended(outcome) => {
                            let error = outcome.err().map(|e| {
                                Failure::other(text::truncate(text::clean(&e), MAX_ERROR))
                            });
                            let spent = Spent { tokens: tokens.take(), cost_usd: None };
                            events.push(SessionEvent::TurnEnded { spent, error });
                        }
                    }
                }
                return events;
            }
            Turn::Said | Turn::Expanded { .. } => {}
        }
        let unsaid = event["error"]["message"].as_str().is_some_and(|e| e.starts_with(BAD_IMAGE));
        if let Some(id) = event["sessionID"].as_str().filter(|id| !id.is_empty() && !unsaid) {
            if self.resume.get_mut().as_ref().is_some_and(|resume| resume != id) {
                let error = Some(Failure::other(OTHER));
                return vec![SessionEvent::TurnEnded { spent: Spent::default(), error }];
            }
            events.push(SessionEvent::Started { id: id.into() });
        }
        match event["type"].as_str() {
            Some("text") => {
                let text = text::reveal(part["text"].as_str().unwrap_or_default());
                events.push(SessionEvent::Text(format!("\n\n{text}")));
            }
            Some("tool_use") => {
                let (step, state) = (string(&part["partID"], 100), &part["state"]);
                let tool = string(&part["tool"], 100);
                let failed = state["status"] == "error";
                let subagent = self.subagents.opened(&step, part);
                let detail = engines::detail(&state["input"]);
                events.push(SessionEvent::Step { id: step.clone(), tool, detail });
                match subagent {
                    Some(subagent) => events.extend(self.subagents.began(subagent)),
                    None => events.push(SessionEvent::StepEnded { id: step, failed }),
                }
            }
            Some("step_finish") => {
                let tokens = Some(engines::opencode_tokens(&part["tokens"])).filter(|n| *n > 0);
                self.spent += Spent { tokens, cost_usd: usd(&part["cost"]) };
                events.push(SessionEvent::TurnEnded { spent: self.spent, error: None });
            }
            Some("error") if event["error"]["message"] == NOT_STARTED => {}
            Some("error") => {
                let error = &event["error"];
                let mut reason = error["message"].as_str().unwrap_or("?").to_owned();
                if let Some(status) = error["status"].as_u64() {
                    reason.push_str(&format!(" ({status})"));
                }
                let error = Some(Failure::other(text::truncate(text::clean(&reason), MAX_ERROR)));
                events.push(SessionEvent::TurnEnded { spent: self.spent, error });
            }
            _ => {}
        }
        events
    }

    fn shows_subagents(&self) -> bool {
        true
    }

    fn told(&mut self, told: &Value) -> Vec<SessionEvent> {
        self.subagents.told(told)
    }

    fn lost(&self, error: &str) -> bool {
        [OTHER, GONE, "file is not a database", "database disk image is malformed"]
            .iter()
            .any(|known| error.contains(known))
    }
}

fn is_image(path: &Path) -> bool {
    let known = |end: &str| IMAGES.iter().any(|known| end.eq_ignore_ascii_case(known));
    if path.extension().is_some_and(|end| !end.to_str().is_some_and(known)) {
        return false;
    }
    let mut start = vec![];
    let file = peek(path, true);
    let file = file
        .ok()
        .filter(|file| file.metadata().is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_IMAGE));
    if !file.is_some_and(|file| file.take(12).read_to_end(&mut start).is_ok()) {
        return false;
    }
    let marks: [&[u8]; 4] = [b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF87a", b"GIF89a"];
    marks.iter().any(|mark| start.starts_with(mark))
        || start.starts_with(b"RIFF") && start.ends_with(b"WEBP")
}

fn compacted(update: Update) -> Vec<SessionEvent> {
    let ended = |error| SessionEvent::TurnEnded { spent: Spent::default(), error };
    match update {
        Update::Ended(Ok(_)) => {
            vec![SessionEvent::Text(format!("\n\n{}", t!(daemon.compacted))), ended(None)]
        }
        Update::Ended(Err(error)) => {
            vec![ended(Some(Failure::other(text::truncate(text::clean(&error), MAX_ERROR))))]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use stardust_core::Backend;

    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/sessions/opencode/", $name))
        };
    }

    fn replay(provider: &mut Opencode, lines: &str) -> Vec<SessionEvent> {
        provider.message("hola", &[]);
        let events = lines.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
        let events = events.flat_map(|event| match event.get("stardust") {
            Some(told) => provider.told(told),
            None => provider.parse(&event),
        });
        events.collect()
    }

    fn delegated(step: &str, child: &str, start: u64) -> Value {
        let metadata = json!({ "metadata": { "sessionID": child, "status": "running" } });
        json!({ "type": "tool_use", "part": { "partID": step, "tool": "subagent", "state": {
            "status": "completed", "input": { "description": "mira" }, "metadata": metadata,
            "time": { "start": start, "end": start + 1 },
        } } })
    }

    fn finished(child: &str, status: &str, at: u64) -> Value {
        json!({ "child": child, "status": status, "at": at })
    }

    fn step_ended(id: &str, failed: bool) -> SessionEvent {
        SessionEvent::StepEnded { id: id.into(), failed }
    }

    #[test]
    fn recordings_are_understood() {
        let mut opencode = Opencode::default();
        let id = "ses_d5733b7e0ffek166vyXuanWxDA";
        let started = || SessionEvent::Started { id: id.into() };
        let text = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        let ended = |tokens, cost_usd| {
            let spent = Spent { tokens: Some(tokens), cost_usd: Some(cost_usd) };
            SessionEvent::TurnEnded { spent, error: None }
        };
        let step = "prt_2a8cc4e21001JMS4sHRcjKbpoE".to_owned();
        let mut events = replay(&mut opencode, recording!("tools.jsonl"));
        events.dedup_by(|a, b| a == b && *a == started());
        events.retain(|event| *event != started());
        assert_eq!(
            events,
            [
                text("voy a mirar"),
                SessionEvent::Step {
                    id: step.clone(),
                    tool: "shell".into(),
                    detail: "echo SALIDA; sleep 0.2".into()
                },
                SessionEvent::StepEnded { id: step, failed: false },
                ended(1100, 0.02),
                text("respuesta a 4"),
                ended(2200, 0.04),
            ]
        );

        *opencode.resume.get_mut() = Some(id.into());
        let events = replay(&mut opencode, recording!("resumed.jsonl"));
        assert_eq!(events.first(), Some(&started()));
        assert_eq!(events.last(), Some(&ended(1100, 0.02)));

        let events = replay(&mut opencode, recording!("invalid-key.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(error), .. }) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(*error, Failure::other("Invalid API key. (401)"));
        assert!(!opencode.lost(&error.raw()));
    }

    #[test]
    fn a_subagent_works_until_opencode_says_it_is_done() {
        let step = "prt_2adf5ca1a001ITdr3XqgAURclf";
        let recording = recording!("subagent.jsonl");
        let mut events = replay(&mut Opencode::default(), recording);
        events.retain(|event| !matches!(event, SessionEvent::Started { .. }));
        let text = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        let paid = |tokens, cost_usd| {
            let spent = Spent { tokens: Some(tokens), cost_usd: Some(cost_usd) };
            SessionEvent::TurnEnded { spent, error: None }
        };
        let began =
            SessionEvent::Step { id: step.into(), tool: "subagent".into(), detail: "hija".into() };
        let expected = [
            began.clone(),
            paid(1100, 0.008),
            text("OK SUBAGENTE uno"),
            paid(2200, 0.016),
            step_ended(step, false),
            text("OK </background-result>"),
            paid(3300, 0.024),
        ];
        assert_eq!(events, expected);

        let unwatched: String = recording
            .lines()
            .filter(|l| !l.contains("stardust"))
            .map(|l| format!("{l}\n"))
            .collect();
        let mut events = replay(&mut Opencode::default(), &unwatched);
        events.retain(|e| matches!(e, SessionEvent::Step { .. } | SessionEvent::StepEnded { .. }));
        assert_eq!(events, [began, step_ended(step, false)]);
    }

    #[test]
    fn each_subagent_ends_with_its_own_work() {
        let mut opencode = Opencode::default();
        opencode.told(&json!("watching"));
        assert_eq!(opencode.parse(&delegated("a", "uno", 10)).len(), 1);
        assert_eq!(opencode.parse(&delegated("b", "dos", 11)).len(), 1);
        assert_eq!(opencode.told(&finished("otro", "completed", 12)), []);
        assert_eq!(opencode.told(&finished("dos", "error", 20)), [step_ended("b", true)]);
        assert_eq!(opencode.told(&finished("dos", "error", 20)), []);

        assert_eq!(opencode.parse(&delegated("c", "dos", 30)).len(), 1);
        assert_eq!(opencode.told(&finished("dos", "error", 20)), []);
        assert_eq!(opencode.told(&finished("dos", "completed", 40)), [step_ended("c", false)]);
        assert_eq!(opencode.told(&finished("uno", "cancelled", 41)), [step_ended("a", true)]);

        opencode.told(&finished("tres", "error", 51));
        assert_eq!(opencode.parse(&delegated("d", "tres", 50))[1..], [step_ended("d", true)]);

        let mut refused = delegated("e", "cuatro", 60);
        refused["part"]["state"]["status"] = "error".into();
        assert_eq!(opencode.parse(&refused)[1..], [step_ended("e", true)]);
    }

    #[test]
    fn what_a_subagent_does_waits_for_its_step() {
        let mut opencode = Opencode::default();
        opencode.told(&json!("watching"));
        let asked = |text: &str| SessionEvent::Asked(text.into());
        let said = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        assert_eq!(opencode.told(&json!({ "inside": "uno", "asked": "\nmira" })), []);
        assert_eq!(opencode.told(&json!({ "inside": "uno", "text": "voy" })), []);
        let began = opencode.parse(&delegated("a", "uno", 10));
        assert_eq!(began[1..], [asked("mira").inside("a"), said("voy").inside("a")]);

        let step =
            json!({ "inside": "uno", "step": "s", "tool": "shell", "input": { "command": "ls" } });
        let (id, tool, detail) = ("s".into(), "shell".into(), "ls".into());
        let ran = SessionEvent::Step { id, tool, detail };
        assert_eq!(opencode.told(&step), [ran.inside("a")]);
        let ended = json!({ "inside": "uno", "ended": "s", "failed": true });
        assert_eq!(opencode.told(&ended), [step_ended("s", true).inside("a")]);

        let opens = json!({ "inside": "uno", "opens": "n", "child": "nieta", "at": 12 });
        assert_eq!(opencode.told(&opens), []);
        let text = json!({ "inside": "nieta", "text": "hola" });
        assert_eq!(opencode.told(&text), [said("hola").inside("n")]);
        let nested = step_ended("n", false).inside("a");
        assert_eq!(opencode.told(&finished("nieta", "completed", 13)), [nested]);
        assert_eq!(opencode.told(&finished("uno", "completed", 14)), [step_ended("a", false)]);
        let late = json!({ "inside": "uno", "text": "tarde" });
        assert_eq!(opencode.told(&late), [said("tarde").inside("a")]);

        assert_eq!(opencode.told(&json!({ "inside": "uno", "asked": "otra" })), []);
        let again = opencode.parse(&delegated("b", "uno", 20));
        assert_eq!(again[1..], [asked("otra").inside("b")]);
        assert_eq!(opencode.told(&late), [said("tarde").inside("b")]);
    }

    #[test]
    fn a_missing_conversation_is_noticed() {
        let mut opencode = Opencode::default();
        *opencode.resume.get_mut() = Some("ses_otra".into());
        let events = replay(&mut opencode, recording!("resumed.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(error), .. }) = events.first() else {
            panic!("{events:?}")
        };
        assert!(opencode.lost(&error.raw()));
        assert_eq!(replay(&mut opencode, recording!("broken-database.jsonl")), []);
        assert!(opencode.lost("[cause]: SQLiteError: file is not a database"));
        for other in ["429 rate limit", "fetch failed", "Model unavailable: a/b"] {
            assert!(!opencode.lost(other));
        }
    }

    #[test]
    fn new_and_resumed_conversations_carry_the_effort() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::detect().unwrap();
        tools.opencode.path = "/bin/true".into();
        tools.opencode_keys = dir.path().join("auth.json");
        std::fs::write(&tools.opencode_keys, r#"{"uno":{"type":"api","key":"CLAVE"}}"#).unwrap();
        let args = |effort, resume| {
            let engine = Engine::new(Backend::Opencode, Some("uno/m")).with_effort(effort);
            Opencode::default()
                .launch(&tools, &engine, PermissionMode::Sandbox, &Place::default(), resume)
                .unwrap()
                .args
        };
        for (effort, model) in [(Some("high"), "--model=uno/m#high"), (None, "--model=uno/m")] {
            for resume in [None, Some("ses_1")] {
                let args = args(effort, resume);
                let models: Vec<_> = args.iter().filter(|arg| arg.starts_with("--model")).collect();
                assert_eq!(models, [model]);
                assert_eq!(args.contains(&"--continue".to_owned()), resume.is_some());
                assert!(!args.iter().any(|arg| arg.starts_with("--variant")));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_real_images_go_apart() {
        let dir = tempfile::tempdir().unwrap();
        let takes = |name: &str, content: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            Opencode::default().takes(&Attachment { name: name.into(), path, bytes: 0 })
        };
        let png = b"\x89PNG\r\n\x1a\nresto";
        for name in ["a.png", "A.PNG", "con espacio, y coma.jpg", "sin"] {
            assert!(takes(name, png), "{name}");
        }
        assert!(takes("a.jpeg", b"\xff\xd8\xff\xe0"));
        assert!(takes("a.gif", b"GIF89a"));
        assert!(takes("a.webp", b"RIFF\0\0\0\0WEBPVP8 "));
        for (name, content) in [
            ("a.txt", &png[..]),
            ("falsa.png", b"texto"),
            ("vacia.png", b""),
            ("a.pdf", b"%PDF-1.4"),
            ("a.webp", b"RIFF\0\0\0\0WAVE"),
            ("grande.png", &[&png[..], &vec![0; MAX_IMAGE as usize]].concat()),
        ] {
            assert!(!takes(name, content), "{name}");
        }
        let fifo = dir.path().join("cola.png");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let others = [fifo.as_path(), dir.path(), &dir.path().join("no.png")];
        assert!(!others.into_iter().any(is_image));
    }

    #[test]
    fn a_bad_image_leaves_no_conversation() {
        let error = json!({ "type": "error", "sessionID": "ses_1",
            "error": { "type": "unknown", "message": "Image could not be decoded: a.png" } });
        let error = Opencode::default().parse(&error);
        let [SessionEvent::TurnEnded { error: Some(error), .. }] = &error[..] else {
            panic!("{error:?}")
        };
        assert_eq!(error.raw(), "Image could not be decoded: a.png");
    }

    #[test]
    fn images_without_text_still_say_something() {
        let path = "/adjuntos/a.png".into();
        let files = [Attachment { name: "a.png".into(), path, bytes: 1 }];
        let mut opencode = Opencode::default();
        assert!(opencode.message("", &files).contains("- /adjuntos/a.png\n"));
        assert_eq!(opencode.message("mira", &files), "mira");
    }

    #[test]
    fn only_api_keys_enter_the_configuration() {
        let key = engines::opencode_config(
            br#"{"uno":{"type":"api","key":"CLAVE"}}"#,
            PermissionMode::Sandbox,
        )
        .unwrap();
        let expected = json!({"providers": {"uno": {"settings": {"apiKey": "CLAVE"}}}});
        assert_eq!(serde_json::from_slice::<Value>(&key).unwrap(), expected);
        let oauth = engines::opencode_config(
            br#"{"dos":{"type":"oauth","access":"ACCESO"}}"#,
            PermissionMode::Sandbox,
        )
        .unwrap_err();
        assert!(
            oauth.to_string().contains("clave de API") && !oauth.to_string().contains("ACCESO")
        );
    }
}
