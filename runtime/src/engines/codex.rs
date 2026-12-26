use anyhow::Result;
use serde_json::Value;
use stardust_core::{Backend, Engine};

use super::{Launch, Parser, Progress, enter, sum};
use crate::{sandbox::Tools, session::codex::Codex};

pub fn launch(tools: &Tools, engine: &Engine, place: &str, prompt: &str) -> Result<Launch> {
    let launch = Launch {
        args: args(engine),
        input: super::with_place(place, prompt),
        env: vec![("CODEX_SQLITE_HOME", "/tmp".into())],
        ..Launch::default()
    };
    enter(tools, Backend::Codex, launch)
}

fn args(engine: &Engine) -> Vec<String> {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--color=never",
        "--skip-git-repo-check",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--dangerously-bypass-approvals-and-sandbox",
    ]
    .map(Into::into)
    .into();
    args.extend(engine.model.as_ref().map(|model| format!("--model={model}")));
    let effort = engine.effort.as_ref();
    args.extend(effort.map(|effort| format!("--config=model_reasoning_effort=\"{effort}\"")));
    args.push("-".into());
    args
}

#[derive(Default)]
pub struct Events {
    tokens: u64,
    last: String,
    session: Codex,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        let item = &event["item"];
        match event["type"].as_str() {
            Some("item.started") => start(item, progress),
            Some("item.completed") => {
                let text = item["text"].as_str().unwrap_or_default();
                match item["type"].as_str() {
                    Some("collab_tool_call" | "sub_agent_activity") => {
                        progress.follow(self.session.agents(item));
                    }
                    Some("agent_message") => {
                        progress.speak(text);
                        self.last = text.into();
                    }
                    Some("error") => progress.say(item["message"].as_str().unwrap_or_default()),
                    _ => {
                        start(item, progress);
                        let output = item["aggregated_output"].as_str().unwrap_or_default();
                        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                        progress.end(item["id"].as_str().unwrap_or_default(), output, failed);
                    }
                }
            }
            Some("turn.completed") => {
                self.tokens = self.tokens.max(tokens(&event["usage"]));
                progress.spent(Some(self.tokens).filter(|tokens| *tokens > 0), None);
                progress.succeed(&self.last);
            }
            Some("turn.failed") => {
                progress.fail(event["error"]["message"].as_str().unwrap_or("?"));
            }
            Some("error") => progress.say(event["message"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
}

pub fn tokens(usage: &Value) -> u64 {
    let input = sum(usage, &["input_tokens"]);
    let new = input.saturating_sub(sum(usage, &["cached_input_tokens"]));
    new.saturating_add(sum(usage, &["output_tokens"]))
}

fn start(item: &Value, progress: &mut Progress) {
    let (tool, input) = match item["type"].as_str() {
        Some("command_execution") => ("Bash", &item["command"]),
        Some("file_change") => ("Edit", &item["changes"][0]["path"]),
        Some("mcp_tool_call") => ("MCP", &item["tool"]),
        Some("web_search") => ("WebSearch", &item["query"]),
        _ => return,
    };
    let id = item["id"].as_str().unwrap_or_default();
    if !progress.is_open(id) {
        progress.start(id, tool, input);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use stardust_core::Spent;

    use super::*;
    use crate::{
        engines::tests::{replay, steps},
        run::RunEvent,
    };

    #[test]
    fn effort_goes_before_the_prompt_only_when_chosen() {
        let engine = Engine::new(Backend::Codex, Some("gpt-6-sol"));
        let plain = args(&engine);
        assert!(plain.ends_with(&["--model=gpt-6-sol".into(), "-".into()]), "{plain:?}");
        assert!(!plain.iter().any(|arg| arg.contains("effort")), "{plain:?}");
        let mut chosen = args(&engine.with_effort(Some("xhigh")));
        let effort = chosen.remove(chosen.len() - 2);
        assert_eq!(effort, r#"--config=model_reasoning_effort="xhigh""#);
        assert_eq!(chosen, plain);
    }

    #[test]
    fn subagents_are_steps_that_last_until_codex_says_they_are_done() {
        let recording = include_str!("../../tests/fixtures/sessions/codex/subagents/stdout.jsonl");
        let (_, _, events) = replay(Backend::Codex, recording, Some(0));
        let id = String::from("item_1");
        let expected = [
            RunEvent::Text("Voy a repartir.".into()),
            RunEvent::StepStarted { id: id.clone(), tool: "Agent".into(), detail: "".into() },
            RunEvent::StepEnded { id, failed: false },
            RunEvent::Text("vale".into()),
        ];
        assert_eq!(events, expected);
    }

    #[test]
    fn events_become_progress() {
        let (outcome, log, events) = replay(
            Backend::Codex,
            r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.started"}
{"type":"item.started","item":{"id":"i1","type":"command_execution","command":"ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"ls","aggregated_output":"a.txt\n","exit_code":0,"status":"completed"}}
{"type":"item.completed","item":{"id":"i2","type":"file_change","changes":[{"path":"b.txt","kind":"add"}],"status":"failed"}}
{"type":"item.completed","item":{"id":"i3","type":"agent_message","text":"Hecho"}}
{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":7,"reasoning_output_tokens":3}}"#,
            Some(0),
        );
        assert_eq!(outcome.unwrap(), "Hecho");
        assert_eq!(log, "▶ Bash: ls\n  │ a.txt\n▶ Edit: b.txt\nHecho\n");
        assert_eq!(steps(&events), ["+Bash", "ok", "+Edit", "mal"]);
        assert_eq!(
            events.last(),
            Some(&RunEvent::Spent(Spent { tokens: Some(47), cost_usd: None }))
        );

        let fail = |message: &str| {
            let line = json!({"type": "turn.failed", "error": {"message": message}}).to_string();
            crate::problem::said(replay(Backend::Codex, &line, Some(1)).0.unwrap_err())
        };
        assert!(fail("You've hit your usage limit").contains("límite de uso"));
        assert!(fail("The 'x' model is not supported when using Codex").contains("modelo"));
        assert!(fail("unexpected status 401 Unauthorized").contains("sesión"));
    }
}
