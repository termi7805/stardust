use std::cell::Cell;

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::{Attachment, Engine, Failure};

use super::{MAX_ERROR, Place, Provider, SessionEvent, offered};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

const SETTINGS: &str = r#"--settings={"cleanupPeriodDays":36500}"#;
const SPENT: &str = "stardust-gastado";

const HIDDEN: &[&str] = &[
    "/clear",
    "/model",
    "/effort",
    "/fast",
    "/rename",
    "/config",
    "/autocompact",
    "/output-style",
    "/auto-mode-setup",
    "/mcp",
    "/agents",
    "/color",
    "/focus",
    "/heapdump",
    "/reload-plugins",
    "/__remote-workflow",
    "/workflow-launch-exec",
];

const LOST: &[&str] = &[
    "No conversation found with session ID",
    "Error: --resume requires a valid session ID",
    "API Error: 400 due to tool use concurrency issues",
    "Prompt is too long · compacted, but",
];

#[derive(Default)]
pub struct Claude {
    interrupts: u32,
    ask: Cell<bool>,
    spent_usd: Cell<f64>,
}

impl Provider for Claude {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".claude/projects", ".stardust/.claude/projects")]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, &place.told, "")?;
        let args = &mut launch.args;
        args.retain(|arg| arg != "--no-session-persistence");
        args.extend(
            ["--input-format=stream-json", "--include-partial-messages", SETTINGS].map(Into::into),
        );
        args.extend(resume.map(|id| format!("--resume={id}")));
        launch.env.push(("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1".into()));
        self.ask.set(resume.is_some());
        self.spent_usd.set(0.);
        Ok(launch)
    }

    fn message(&mut self, text: &str, _files: &[Attachment]) -> String {
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        });
        if !self.ask.take() {
            return format!("{message}\n");
        }
        let spent = json!({
            "type": "control_request",
            "request_id": SPENT,
            "request": { "subtype": "get_usage" },
        });
        format!("{spent}\n{message}\n")
    }

    fn interrupt(&mut self) -> Option<String> {
        self.interrupts += 1;
        let request = json!({
            "type": "control_request",
            "request_id": format!("stardust-{}", self.interrupts),
            "request": { "subtype": "interrupt" },
        });
        Some(format!("{request}\n"))
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let response = &event["response"];
        if event["type"] == "control_response" && response["request_id"] == SPENT {
            self.spent_usd.set(usd(&response["response"]["session"]["total_cost_usd"]));
        }
        let mut events = parse(event);
        for event in &mut events {
            if let SessionEvent::TurnEnded { cost_usd, .. } = event {
                *cost_usd = (*cost_usd - self.spent_usd.get()).max(0.);
            }
        }
        events
    }

    fn lost(&self, error: &str) -> bool {
        error.lines().any(|line| LOST.iter().any(|lost| line.starts_with(lost)))
    }

    fn knows_place(&self) -> bool {
        true
    }

    fn hidden(&self) -> &'static [&'static str] {
        HIDDEN
    }

    fn max_kept_mb(&self) -> u64 {
        64
    }
}

fn usd(value: &Value) -> f64 {
    value.as_f64().filter(|c| c.is_finite()).unwrap_or(0.).max(0.)
}

fn local(text: &str) -> Option<SessionEvent> {
    let text = text.trim();
    (!text.is_empty()).then(|| SessionEvent::Text(format!("\n\n{}", text::reveal(text))))
}

fn printed(content: &Value) -> Option<&str> {
    let text = content.as_str()?.strip_prefix("<local-command-stdout>")?;
    text.strip_suffix("</local-command-stdout>")
}

fn parse(event: &Value) -> Vec<SessionEvent> {
    let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
    let blocks = || event["message"]["content"].as_array().into_iter().flatten();
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            let commands = event["slash_commands"].as_array().map(|all| {
                let names = all.iter().filter_map(Value::as_str);
                SessionEvent::Commands(offered('/', names.map(|name| (name, None))))
            });
            let mut events = vec![
                SessionEvent::Started { id: string(&event["session_id"], 100) },
                SessionEvent::Model(string(&event["model"], 100)),
            ];
            events.extend(commands);
            events
        }
        Some("stream_event") => match event["event"]["delta"]["text"].as_str() {
            Some(text) => vec![SessionEvent::Text(text::reveal(text))],
            None if event["event"]["content_block"]["type"] == "text" => {
                vec![SessionEvent::Text("\n\n".into())]
            }
            None => vec![],
        },
        Some("assistant")
            if event["message"]["model"] == "<synthetic>"
                && event["error"].is_null()
                && event["parent_tool_use_id"].is_null() =>
        {
            blocks().filter_map(|b| local(b["text"].as_str()?)).collect()
        }
        Some("assistant") => blocks()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| SessionEvent::Step {
                id: string(&b["id"], 100),
                tool: string(&b["name"], 100),
                detail: engines::detail(&b["input"]),
            })
            .collect(),
        Some("user") => blocks()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| SessionEvent::StepEnded {
                id: string(&b["tool_use_id"], 100),
                failed: b["is_error"] == true,
            })
            .chain(printed(&event["message"]["content"]).and_then(local))
            .collect(),
        Some("result") => {
            let failed = event["is_error"] == true || event["subtype"] != "success";
            let reason = event["result"]
                .as_str()
                .or(event["errors"][0].as_str())
                .or(event["subtype"].as_str());
            let error = failed.then(|| {
                Failure::other(text::truncate(text::clean(reason.unwrap_or("?")), MAX_ERROR))
            });
            vec![SessionEvent::TurnEnded { cost_usd: usd(&event["total_cost_usd"]), error }]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::Backend;

    use super::*;

    #[test]
    fn effort_is_passed_when_starting_and_when_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::detect().unwrap();
        tools.accounts = dir.path().join("cuentas");
        crate::accounts::save_key(&tools, Backend::Claude, "sk-de-prueba").unwrap();
        let plain = Engine::new(Backend::Claude, None);
        let chosen = plain.clone().with_effort(Some("max"));
        for resume in [None, Some("90e21e43-2429-484e-9402-7b9008603bf7")] {
            let efforts = |engine| {
                let launch =
                    Claude::default().launch(&tools, engine, &Place::default(), resume).unwrap();
                assert!(launch.env.contains(&("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1".into())));
                let resumed = launch.args.iter().any(|arg| arg.starts_with("--resume="));
                assert_eq!(resumed, resume.is_some());
                let efforts = launch.args.into_iter().filter(|arg| arg.contains("effort"));
                efforts.collect::<Vec<_>>()
            };
            assert!(efforts(&plain).is_empty());
            assert_eq!(efforts(&chosen), ["--effort=max"]);
        }
    }

    #[test]
    fn translates_a_turn() {
        let delta = |text: &str| json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}}});
        assert_eq!(parse(&delta("ho\u{202e}la")), [SessionEvent::Text("ho⟨U+202E⟩la".into())]);
        let step = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "repetido"},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]}});
        let expected =
            SessionEvent::Step { id: "t1".into(), tool: "Bash".into(), detail: "ls".into() };
        assert_eq!(parse(&step), [expected]);
        let limit = json!({"type": "result", "subtype": "success", "is_error": true, "result": "You've hit your limit", "total_cost_usd": 0.5});
        let error = Some(Failure::other("You've hit your limit"));
        assert_eq!(parse(&limit), [SessionEvent::TurnEnded { cost_usd: 0.5, error }]);
    }

    fn replay(claude: &mut Claude, recording: &str) -> Vec<SessionEvent> {
        recording.lines().flat_map(|l| claude.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn a_resumed_conversation_only_counts_its_own_cost() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/resumed.jsonl");
        let mut claude = Claude::default();
        claude.ask.set(true);
        let first = claude.message("uno", &[]);
        assert!(first.lines().count() == 2 && first.contains("get_usage"));
        assert_eq!(claude.message("dos", &[]).lines().count(), 1);

        let mut events = replay(&mut claude, recording);
        let Some(SessionEvent::TurnEnded { cost_usd, error: None }) = events.pop() else {
            panic!()
        };
        assert!((cost_usd - 0.84).abs() < 1e-9, "{cost_usd}");
        let id = "toolu_1798128444480351717".to_owned();
        assert_eq!(
            events,
            [
                SessionEvent::Started { id: "90e21e43-2429-484e-9402-7b9008603bf7".into() },
                SessionEvent::Model("claude-opus-5-6".into()),
                SessionEvent::Step {
                    id: id.clone(),
                    tool: "Bash".into(),
                    detail: "echo hecho".into()
                },
                SessionEvent::StepEnded { id, failed: false },
                SessionEvent::Text("\n\n".into()),
                SessionEvent::Text("respuesta ".into()),
                SessionEvent::Text("a ".into()),
                SessionEvent::Text("tool_result:\"hecho\"".into()),
            ]
        );
    }

    #[test]
    fn local_answers_are_shown_once_and_model_answers_are_not_repeated() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/commands.jsonl");
        let mut turns = vec![String::new()];
        for event in replay(&mut Claude::default(), recording) {
            match event {
                SessionEvent::Text(text) => *turns.last_mut().unwrap() += &text,
                SessionEvent::TurnEnded { error, .. } => {
                    turns.last_mut().unwrap().extend(error.map(|e| format!("[{}]", e.raw())));
                    turns.push(String::new());
                }
                _ => {}
            }
        }
        let expected = [
            "\n\n## Context Usage\n\n**Tokens:** 2.3k / 400k (1%)",
            "\n\nGoal set: terminar\n\nrespuesta-modelo-2",
            "\n\nCompacted",
            "[API Error: 400 simulado]",
            "",
        ];
        assert_eq!(turns, expected);
    }

    #[test]
    fn a_subagent_does_not_speak_in_the_conversation() {
        let said = |parent: Value| {
            json!({"type": "assistant", "parent_tool_use_id": parent,
                "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "x"}]}})
        };
        assert_eq!(parse(&said(json!("t1"))), []);
        assert_eq!(parse(&said(Value::Null)), [SessionEvent::Text("\n\nx".into())]);
    }

    #[test]
    fn its_commands_are_offered() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/commands.jsonl");
        let events = replay(&mut Claude::default(), recording);
        let SessionEvent::Commands(all) = &events[2] else { panic!("{events:?}") };
        let has = |name: &str| all.iter().any(|c| c.name == name);
        assert!(["/mio", "/pinta", "/compact", "/context", "/init"].into_iter().all(has));
        assert!(HIDDEN.iter().all(|name| has(name)));
    }

    #[test]
    fn only_a_useless_conversation_is_lost() {
        let mut claude = Claude::default();
        let events =
            replay(&mut claude, include_str!("../../tests/fixtures/sessions/claude/missing.jsonl"));
        let [SessionEvent::TurnEnded { error: Some(error), .. }] = &events[..] else { panic!() };
        let error = &error.raw();
        assert!(claude.lost(error));
        assert!(claude.lost(&format!("Claude Code terminó con código 1\n{error}")));
        for error in [
            "Failed to authenticate. API Error: 401 OAuth token has expired. Please obtain a new token",
            "Not logged in · Please run /login",
            "API Error: Request rejected (429) · This request would exceed your account's rate limit.",
            "API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)",
            "Prompt is too long · automatic compaction failed: rate limit",
            "Claude Code terminó a la fuerza: seguramente superó el límite de memoria\n",
        ] {
            assert!(!claude.lost(error), "{error}");
        }
    }
}
