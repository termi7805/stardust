use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    time::Duration,
};

use anyhow::Result;
use serde_json::Value;
use stardust_core::{
    Attachment, Engine, Failure, PermissionDecision, PermissionMode, Spent, ToolKind,
};

use super::{
    MAX_ERROR, Message, Place, Provider, SessionEvent, offered,
    transcript::{self, Transcript},
    valid_id,
};
use crate::{
    acp::{Client, Update},
    engines::{self, Launch},
    sandbox::Tools,
    text, tool_kind,
};

pub const READY: bool = true;

const HIDDEN: &[&str] = &["/browser", "/schedule"];
const QUESTION: &str = "ask_question";
const GOAL_MARKS: [&str; 2] = ["<!-- GOAL_COMPLETE -->", "<!-- GOAL_CANCELLED -->"];

const BRAIN: &str = ".gemini/antigravity-cli/brain";
const OWN: &str = ".system_generated";
const MAX_FOLLOWED: usize = 200;

#[derive(Default)]
pub struct Antigravity {
    client: RefCell<Client>,
    shown: RefCell<Shown>,
    subagents: RefCell<Subagents>,
}

#[derive(Default)]
struct Subagents {
    brain: PathBuf,
    parent: String,
    waiting: HashSet<String>,
    known: HashSet<String>,
    followed: Vec<Followed>,
}

struct Followed {
    id: String,
    transcript: Transcript,
    open: VecDeque<String>,
}

#[derive(Default)]
struct Shown {
    asked: VecDeque<String>,
    anything: bool,
    questions: HashSet<String>,
    artifacts: HashMap<String, String>,
    held: String,
    tokens: Option<u64>,
}

impl Provider for Antigravity {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[
            (".gemini/antigravity-cli/conversations", ".gemini/antigravity-cli/conversations"),
            (BRAIN, BRAIN),
        ]
    }

    fn stays(&self, _mode: PermissionMode) -> bool {
        true
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        mode: PermissionMode,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut client = Client::for_engine(engine, resume).with_auto_approve(!mode.asks());
        client.cwd = place.path.clone();
        self.client.replace(client);
        self.shown.take();
        let brain = place.state.join(BRAIN);
        self.subagents.replace(Subagents { brain, ..Subagents::default() });
        engines::launch(tools, engine, mode, &place.told, "")
    }

    fn takes(&self, _file: &Attachment) -> bool {
        true
    }

    fn message(&mut self, text: &str, files: &[Attachment]) -> String {
        self.shown.get_mut().asked.push_back(text.into());
        let client = self.client.get_mut();
        client.attach(Message { text: text.into(), files: files.into() });
        client.output()
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> String {
        let client = self.client.get_mut();
        client.decide_permission(id, decision);
        client.output()
    }

    fn deny_pending(&mut self) -> String {
        let client = self.client.get_mut();
        client.deny_all_pending();
        client.output()
    }

    fn hidden(&self) -> &'static [&'static str] {
        HIDDEN
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let shown = self.shown.get_mut();
        let updates = self.client.get_mut().receive(event).into_iter();
        let events: Vec<_> = updates.flat_map(|update| shown.translate(update)).collect();
        let subagents = self.subagents.get_mut();
        events.iter().for_each(|event| subagents.notice(event));
        if !events.iter().any(SessionEvent::ends) {
            return events;
        }
        subagents.follow().into_iter().chain(events).collect()
    }

    fn shows_subagents(&self) -> bool {
        true
    }

    fn following(&self) -> bool {
        let subagents = self.subagents.borrow();
        !subagents.waiting.is_empty() || !subagents.followed.is_empty()
    }

    fn follow(&mut self) -> Vec<SessionEvent> {
        self.subagents.get_mut().follow()
    }

    fn reply(&mut self) -> String {
        self.client.get_mut().output()
    }

    fn busy(&self) -> bool {
        self.client.borrow().busy()
    }

    fn broken(&self) -> bool {
        self.client.borrow().broken()
    }

    fn lost(&self, error: &str) -> bool {
        error.starts_with("Failed to read session ")
    }

    fn start_limit(&self) -> Option<Duration> {
        Some(Duration::from_secs(5 * 60))
    }

    fn moving(&self) -> bool {
        self.client.borrow().working()
    }
}

impl Shown {
    fn translate(&mut self, update: Update) -> Vec<SessionEvent> {
        let mut events = vec![];
        if !self.held.is_empty() && !matches!(update, Update::Text { new: false, .. }) {
            events.push(SessionEvent::Text(std::mem::take(&mut self.held)));
        }
        match update {
            Update::Started(id) => events.push(SessionEvent::Started { id }),
            Update::Model(model) => {
                events.push(SessionEvent::Model(text::one_line(&model, 100)));
            }
            Update::Text { text, new } => {
                self.anything = true;
                let text = self.unmarked(&text::reveal(&text));
                events.push(SessionEvent::Text(if new { format!("\n\n{text}") } else { text }));
            }
            Update::Commands(all) => {
                let all = all.iter().map(|(name, about)| (&name[..], about.as_deref()));
                events.push(SessionEvent::Commands(offered('/', all)));
            }
            Update::Tool { id, name, input } => {
                self.anything = true;
                let id = text::one_line(&id, 100);
                if name == QUESTION {
                    self.questions.insert(id.clone());
                }
                if let Some(content) = artifact(&input) {
                    self.artifacts.insert(id.clone(), content);
                }
                let (tool, detail) = (text::one_line(&name, 100), engines::detail(&input));
                let asked = input["Prompt"].as_str().filter(|_| is_subagent(&tool));
                let asked = asked.map(|asked| SessionEvent::Asked(text::reveal(asked.trim())));
                let asked = asked.map(|asked| asked.inside(&id));
                events.push(SessionEvent::Step { id, tool, detail });
                events.extend(asked);
            }
            Update::ToolEnded { id, failed, .. } => {
                let id = text::one_line(&id, 100);
                self.questions.remove(&id);
                let artifact = self.artifacts.remove(&id).filter(|_| !failed);
                events.push(SessionEvent::StepEnded { id, failed });
                events.extend(
                    artifact.map(|content| {
                        SessionEvent::Text(format!("\n\n{}", text::reveal(&content)))
                    }),
                );
            }
            Update::PermissionRequest { id, tool, detail, allow_session } => {
                events.push(SessionEvent::PermissionRequest { id, tool, detail, allow_session });
            }
            Update::Usage(tokens) => self.tokens = Some(tokens),
            Update::Ended(outcome) => {
                let Self { asked, anything, questions, tokens, .. } = std::mem::take(self);
                self.asked = asked;
                let asked = self.asked.pop_front().unwrap_or_default();
                let ended = |id| SessionEvent::StepEnded { id, failed: false };
                if outcome.is_ok() {
                    events.extend(questions.into_iter().map(ended));
                    if !anything && let Some(command) = asked.strip_prefix('/') {
                        let (name, detail) =
                            command.split_once(char::is_whitespace).unwrap_or((command, ""));
                        let id = text::one_line(name, 100);
                        let (tool, detail) = (id.clone(), text::one_line(detail, 100));
                        events.push(SessionEvent::Step { id: id.clone(), tool, detail });
                        events.push(ended(id));
                    }
                }
                let error = outcome.err().map(|e| text::truncate(text::clean(&e), MAX_ERROR));
                let error = error.map(Failure::other);
                let spent = Spent { tokens, cost_usd: None };
                events.push(SessionEvent::TurnEnded { spent, error });
            }
        }
        events
    }

    fn unmarked(&mut self, text: &str) -> String {
        let mut text = std::mem::take(&mut self.held) + text;
        for mark in GOAL_MARKS {
            text = text.replace(mark, "");
        }
        if let Some(at) = text.rfind('<')
            && GOAL_MARKS.iter().any(|mark| mark.starts_with(&text[at..]))
        {
            self.held = text.split_off(at);
        }
        text
    }
}

impl Subagents {
    fn notice(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::Started { id } if valid_id(id) => self.parent = id.clone(),
            SessionEvent::Step { id, tool, .. } if is_subagent(tool) => {
                self.waiting.insert(id.clone());
            }
            SessionEvent::TurnEnded { .. } => self.waiting.clear(),
            _ => {}
        }
    }

    fn follow(&mut self) -> Vec<SessionEvent> {
        self.find();
        let mut events = vec![];
        for Followed { id, transcript, open } in &mut self.followed {
            let news = transcript.news();
            let done = news.iter().flat_map(|line| did(line, open));
            events.extend(done.map(|event| event.inside(id)));
        }
        events
    }

    fn find(&mut self) {
        if self.waiting.is_empty() || self.parent.is_empty() {
            return;
        }
        for name in transcript::list(&self.brain.join(&self.parent).join(OWN).join("subagents")) {
            let Some(child) = name.strip_suffix(".json").filter(|child| valid_id(child)) else {
                continue;
            };
            if self.known.contains(child) || self.followed.len() >= MAX_FOLLOWED {
                continue;
            }
            let own = self.brain.join(child).join(OWN);
            let messages = own.join("messages");
            let call = transcript::list(&messages).into_iter().find_map(|name| {
                let message = transcript::json(&self.brain, &messages.join(name))?;
                let call = message["sourceMetadata"]["tool"]["toolCall"]["id"].as_str()?;
                Some(text::one_line(call, 100))
            });
            let Some(id) = call else { continue };
            self.known.insert(child.into());
            if self.waiting.remove(&id) {
                let path = own.join("logs/transcript.jsonl");
                let transcript = Transcript::new(&self.brain, path);
                self.followed.push(Followed { id, transcript, open: VecDeque::new() });
            }
        }
    }
}

fn is_subagent(tool: &str) -> bool {
    tool_kind(tool) == ToolKind::Subagent
}

fn did(line: &Value, open: &mut VecDeque<String>) -> Vec<SessionEvent> {
    if line["source"] != "MODEL" {
        return vec![];
    }
    if line["type"] != "PLANNER_RESPONSE" {
        let failed = matches!(line["status"].as_str(), Some("ERROR" | "INVALID" | "CANCELED"));
        let ended = open.pop_front().map(|id| SessionEvent::StepEnded { id, failed });
        return ended.into_iter().collect();
    }
    let ended = open.drain(..).map(|id| SessionEvent::StepEnded { id, failed: false });
    let mut events: Vec<_> = ended.collect();
    let said = text::reveal(line["content"].as_str().unwrap_or_default().trim());
    events.extend((!said.is_empty()).then(|| SessionEvent::Text(format!("\n\n{said}"))));
    for (n, call) in line["tool_calls"].as_array().into_iter().flatten().enumerate() {
        let id = format!("{}-{n}", line["step_index"]);
        let tool = text::one_line(call["name"].as_str().unwrap_or("?"), 100);
        let args = call["args"].as_object().into_iter().flatten();
        let args = args.map(|(name, value)| (name.clone(), plain(value)));
        let detail = engines::detail(&Value::Object(args.collect()));
        open.push_back(id.clone());
        events.push(SessionEvent::Step { id, tool, detail });
    }
    events
}

fn plain(value: &Value) -> Value {
    let inner = value.as_str().and_then(|text| serde_json::from_str(text).ok());
    inner.unwrap_or_else(|| value.clone())
}

fn artifact(input: &Value) -> Option<String> {
    if input["ArtifactMetadata"]["UserFacing"] != true {
        return None;
    }
    let edits = input["Edits"].as_array().into_iter().flatten();
    let parts = [&input["Content"], &input["Replacement"]].into_iter();
    let parts = parts.chain(edits.map(|edit| &edit["Replacement"])).filter_map(Value::as_str);
    let text = parts.collect::<Vec<_>>().join("\n\n");
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/acp/antigravity/", $name))
        };
    }

    fn replay(agent: &mut Antigravity, lines: &str) -> Vec<SessionEvent> {
        lines.lines().flat_map(|l| agent.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn translates_recordings() {
        let mut agent = Antigravity::default();
        agent.message("HERRAMIENTA", &[]);
        agent.message("hola", &[]);
        assert!(!agent.moving());
        let events = replay(&mut agent, recording!("two-turns.jsonl"));
        let [SessionEvent::Started { id }, SessionEvent::Model(model), rest @ ..] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert!(super::super::valid_id(id) && model == "gemini-4-neon-high");
        let SessionEvent::Step { id, tool, detail } = &rest[0] else { panic!("{rest:?}") };
        assert_eq!((&tool[..], &detail[..]), ("run_command", "echo hola"));
        let text = || SessionEvent::Text("\n\nrespuesta final".into());
        let ended = |tokens| {
            let spent = Spent { tokens: Some(tokens), cost_usd: None };
            SessionEvent::TurnEnded { spent, error: None }
        };
        let step = SessionEvent::StepEnded { id: id.clone(), failed: false };
        assert_eq!(rest[1..], [step, text(), ended(30), text(), ended(15)]);
        assert!(agent.moving() && !agent.busy());
    }

    #[test]
    fn subagents_work_until_the_turn_ends() {
        let mut agent = Antigravity::default();
        agent.message("uno", &[]);
        let events = replay(&mut agent, recording!("subagents.jsonl"));
        let started: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Step { id, tool, detail } => Some((id, &tool[..], &detail[..])),
                _ => None,
            })
            .collect();
        let [(one, ..), (two, ..)] = started[..] else { panic!("{events:?}") };
        let tool = "invoke_subagent";
        let details = ["Core Auditor: SUBTAREA uno", "App Auditor: SUBTAREA dos FALLA"];
        assert_eq!(started, [(one, tool, details[0]), (two, tool, details[1])]);
        let ended = |id: &String| SessionEvent::StepEnded { id: id.clone(), failed: false };
        let spent = Spent { tokens: Some(60), cost_usd: None };
        let end = SessionEvent::TurnEnded { spent, error: None };
        assert_eq!(events[events.len() - 3..], [ended(one), ended(two), end]);
        let count = events.iter().filter(|e| matches!(e, SessionEvent::StepEnded { .. })).count();
        assert_eq!(count, 2);
    }

    #[test]
    fn what_a_subagent_does_is_read_from_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let (parent, child) = ("padre", "145ac2de-199a-46e2-9cf2-fd222d013c45");
        let own = |agent: &str| dir.path().join(agent).join(OWN);
        for folder in
            [own(parent).join("subagents"), own(child).join("messages"), own(child).join("logs")]
        {
            std::fs::create_dir_all(folder).unwrap();
        }
        let call = "0e167406-71d0-48ab-bc92-101813cb562b";
        let mut agent = Antigravity::default();
        agent.subagents.replace(Subagents { brain: dir.path().into(), ..Default::default() });
        agent.subagents.get_mut().notice(&SessionEvent::Started { id: parent.into() });
        let update =
            |update: Value| json!({ "method": "session/update", "params": { "update": update } });
        let start = agent.parse(&update(json!({
            "sessionUpdate": "tool_call", "toolCallId": call, "name": "invoke_subagent",
            "title": "x", "status": "in_progress",
            "rawInput": { "Prompt": "SUBTAREA uno", "Role": "Revisor" },
        })));
        let inside = |event: SessionEvent| event.inside(call);
        assert_eq!(start[1..], [inside(SessionEvent::Asked("SUBTAREA uno".into()))]);
        assert!(agent.following() && agent.follow().is_empty());

        std::fs::write(own(parent).join(format!("subagents/{child}.json")), "{}").unwrap();
        let write = |name: &str, text: &str| std::fs::write(own(child).join(name), text).unwrap();
        write("messages/read.json", "{}");
        write("messages/uno.json", recording!("subagents/message.json"));
        write("logs/transcript.jsonl", recording!("subagents/transcript.jsonl"));
        let step = |id: &str, tool: &str, detail: &str| {
            let (id, tool, detail) = (id.into(), tool.into(), detail.into());
            inside(SessionEvent::Step { id, tool, detail })
        };
        let ended = |id: &str, failed| inside(SessionEvent::StepEnded { id: id.into(), failed });
        let text = |text: &str| inside(SessionEvent::Text(format!("\n\n{text}")));
        let expected = [
            text("Miro la carpeta."),
            step("1-0", "run_command", "echo uno; exit 2"),
            step("1-1", "read_file", "/s/w/nota.txt"),
            ended("1-0", true),
            ended("1-1", false),
            step("4-0", "read_file", "/no/existe"),
            ended("4-0", true),
            text("Informe final."),
        ];
        assert_eq!(agent.follow(), expected);
        assert!(agent.follow().is_empty());
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let agent = Antigravity::default();
        assert!(agent.lost("Failed to read session x; retry, or load it with session/load"));
        for error in [
            "You have exhausted your quota on this model.",
            "Authentication required",
            "Unknown model ID: x",
            "cancelled",
        ] {
            assert!(!agent.lost(error), "{error}");
        }
        let mut agent = Antigravity::default();
        agent.message("uno", &[]);
        let events = replay(&mut agent, recording!("not-logged-in.jsonl"));
        let error = Some(Failure::other("Authentication required"));
        assert_eq!(events, [SessionEvent::TurnEnded { spent: Spent::default(), error }]);
        assert!(agent.broken() && !agent.moving());
    }

    #[test]
    fn the_commands_are_offered_with_their_description() {
        let events = replay(&mut Antigravity::default(), recording!("commands.jsonl"));
        let [SessionEvent::Commands(commands)] = &events[..] else { panic!("{events:?}") };
        let shown = commands.iter().map(|c| (&c.name[..], c.description.as_deref()));
        let shown: Vec<_> = shown.collect();
        assert_eq!(shown, [("/compact", Some("Compact the conversation")), ("/init", None)]);
    }

    #[test]
    fn commands_that_do_not_work_here_are_hidden() {
        assert_eq!(Antigravity::default().hidden(), ["/browser", "/schedule"]);
    }

    #[test]
    fn what_a_command_does_is_seen() {
        let mut agent = Antigravity::default();
        for text in
            ["PRIMERO", "/usage", "/compact lo de antes", "/plan", "/goal", "/grill-me", "a"]
        {
            agent.message(text, &[]);
        }
        let events = replay(&mut agent, recording!("commands-run.jsonl"));
        let events: Vec<_> = events.into_iter().skip(2).collect();
        let turns: Vec<_> =
            events.split_inclusive(|e| matches!(e, SessionEvent::TurnEnded { .. })).collect();
        let text = |text: &str| SessionEvent::Text(text.into());
        let step = |id: &str, tool: &str, detail: &str| SessionEvent::Step {
            id: id.into(),
            tool: tool.into(),
            detail: detail.into(),
        };
        let done = |id: &str| SessionEvent::StepEnded { id: id.into(), failed: false };
        let paid = |tokens| {
            let spent = Spent { tokens: Some(tokens), cost_usd: None };
            SessionEvent::TurnEnded { spent, error: None }
        };
        let [first, usage, compact, plan, goal, question, answer] = turns[..] else {
            panic!("{turns:?}")
        };
        assert_eq!(first, [text("\n\nR1 PRIMERO"), paid(15)]);
        assert!(matches!(&usage[0], SessionEvent::Text(t) if t.contains("### Session")));
        assert_eq!(compact, [step("compact", "compact", "lo de antes"), done("compact"), paid(15)]);
        let [SessionEvent::Step { id, .. }, shown @ ..] = plan else { panic!("{plan:?}") };
        assert_eq!(shown[..2], [done(id), text("\n\n# Plan\nPrimer paso")]);
        let said: String = goal
            .iter()
            .filter_map(|e| if let SessionEvent::Text(text) = e { Some(&text[..]) } else { None })
            .collect();
        assert!(said.trim_end().ends_with("hecho") && !said.contains('<'), "{said}");
        let [SessionEvent::Step { id, tool, .. }, asked, ended, last] = question else {
            panic!("{question:?}")
        };
        assert_eq!(tool, "ask_question");
        assert!(matches!(asked, SessionEvent::Text(t) if t.contains("- [1] rojo")));
        assert_eq!((ended, last), (&done(id), &paid(15)));
        assert!(matches!(answer, [SessionEvent::Text(_), last] if *last == paid(15)));
        assert!(!agent.busy());
    }

    #[test]
    fn only_the_goal_marks_are_removed() {
        let mut agent = Antigravity::default();
        let mut say = |text: &str| {
            let update = json!({ "sessionUpdate": "agent_message_chunk", "messageId": "1",
                "content": { "type": "text", "text": text } });
            let events = json!({ "method": "session/update", "params": { "update": update } });
            let events = agent.parse(&events).into_iter();
            events.map(|e| if let SessionEvent::Text(t) = e { t } else { panic!() }).collect()
        };
        let said: Vec<String> = ["a <", "b> <!-", "- x --> <!-- GOAL_", "CANCELLED -->."]
            .into_iter()
            .map(&mut say)
            .collect();
        assert_eq!(said, ["\n\na ", "<b> ", "<!-- x --> ", "."]);
    }

    #[test]
    fn a_failed_or_private_artifact_is_not_shown() {
        let input = |facing: bool| {
            json!({ "Path": "/x", "ArtifactMetadata": { "UserFacing": facing },
                "Edits": [{ "Target": "a", "Replacement": "b" }, { "Target": "c", "Replacement": "d" }] })
        };
        assert_eq!(artifact(&input(true)).as_deref(), Some("b\n\nd"));
        assert_eq!(artifact(&input(false)), None);
        assert_eq!(artifact(&json!({ "Content": "x" })), None);
        let mut shown = Shown::default();
        let (id, name) = ("1".to_owned(), "edit_file".to_owned());
        shown.translate(Update::Tool { id: id.clone(), name, input: input(true) });
        let events = shown.translate(Update::ToolEnded { id, output: String::new(), failed: true });
        assert_eq!(events, [SessionEvent::StepEnded { id: "1".into(), failed: true }]);
    }
}
