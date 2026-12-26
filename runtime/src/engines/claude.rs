use std::collections::HashSet;

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Backend, Engine};

use super::{Launch, Parser, Progress, enter, sum, usd};
use crate::{sandbox::Tools, text};

pub fn launch(tools: &Tools, engine: &Engine, place: &str, prompt: &str) -> Result<Launch> {
    let model = engine.model.as_deref();
    let mut args: Vec<String> = [
        "--print",
        "--output-format=stream-json",
        "--verbose",
        "--permission-mode=bypassPermissions",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--no-chrome",
    ]
    .map(Into::into)
    .into();
    args.push(format!("--append-system-prompt={}", place));
    args.extend(model.map(|m| format!("--model={m}")));
    args.extend(engine.effort.as_ref().map(|effort| format!("--effort={effort}")));
    let launch = Launch {
        args,
        input: prompt.into(),
        env: vec![
            ("CLAUDE_CONFIG_DIR", tools.home.join(".stardust/.claude").into()),
            ("ANTHROPIC_CONFIG_DIR", tools.home.join(".stardust/.anthropic").into()),
            ("ENABLE_CLAUDEAI_MCP_SERVERS", "false".into()),
            ("DISABLE_AUTOUPDATER", "1".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ],
        ..Launch::default()
    };
    enter(tools, Backend::Claude, launch)
}

pub fn tokens(usage: &Value) -> u64 {
    sum(usage, &["input_tokens", "output_tokens", "cache_creation_input_tokens"])
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

#[derive(Default)]
pub struct Events {
    done: u64,
    current: (String, u64),
    behind: HashSet<String>,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => progress.model(&event["model"]),
            Some("system") if event["task_type"] == "local_agent" => {
                let id = event["tool_use_id"].as_str().filter(|_| event["is_backgrounded"] == true);
                self.behind.extend(id.map(Into::into));
            }
            Some("system") if event["subtype"] == "task_notification" => {
                let id = event["tool_use_id"].as_str().unwrap_or_default();
                if self.behind.remove(id) {
                    progress.end(id, "", event["status"] != "completed");
                }
            }
            Some("assistant") => {
                let own = event["parent_tool_use_id"].is_null();
                self.assistant(&event["message"], own, progress);
            }
            Some("user") => {
                for block in event["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        let id = block["tool_use_id"].as_str().unwrap_or_default();
                        if self.behind.contains(id) {
                            continue;
                        }
                        let output = content_text(&block["content"]);
                        progress.end(id, &output, block["is_error"] == true);
                    }
                }
            }
            Some("result") => self.result(event, progress),
            _ => {}
        }
    }
}

impl Events {
    fn assistant(&mut self, message: &Value, own: bool, progress: &mut Progress) {
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") if own => progress.speak(block["text"].as_str().unwrap_or_default()),
                Some("text") => progress.say(block["text"].as_str().unwrap_or_default()),
                Some("tool_use") => progress.start(
                    block["id"].as_str().unwrap_or_default(),
                    block["name"].as_str().unwrap_or("?"),
                    &block["input"],
                ),
                _ => {}
            }
        }
        let count = tokens(&message["usage"]);
        if count > 0 {
            let id = text::one_line(message["id"].as_str().unwrap_or_default(), 100);
            if self.current.0 != id {
                self.done = self.done.saturating_add(self.current.1);
            }
            self.current = (id, count);
            progress.spent(Some(self.done.saturating_add(count)), None);
        }
    }

    fn result(&mut self, event: &Value, progress: &mut Progress) {
        let total = tokens(&event["usage"]);
        let seen = self.done.saturating_add(self.current.1);
        let tokens = [total, seen].into_iter().find(|tokens| *tokens > 0);
        progress.spent(tokens, usd(&event["total_cost_usd"]));

        let text = event["result"].as_str().unwrap_or_default().trim();
        if event["subtype"] == "success" && event["is_error"] != true {
            return progress.succeed(text);
        }
        let errors = event["errors"].as_array().into_iter().flatten().filter_map(Value::as_str);
        let mut errors: Vec<&str> = errors.collect();
        errors.extend((!text.is_empty()).then_some(text));
        if errors.is_empty() {
            errors.push(event["subtype"].as_str().unwrap_or("?"));
        }
        progress.fail(&errors.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use stardust_core::Spent;

    use super::*;
    use crate::{engines::Stream, run::RunEvent};

    #[test]
    fn only_a_chosen_effort_is_passed() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::detect().unwrap();
        tools.accounts = dir.path().join("cuentas");
        crate::accounts::save_key(&tools, Backend::Claude, "sk-de-prueba").unwrap();
        let args = |engine: Engine| launch(&tools, &engine, "", "").unwrap().args;
        let engine = Engine::new(Backend::Claude, Some("claude-opus-5-6"));
        let plain = args(engine.clone());
        assert!(!plain.iter().any(|arg| arg.contains("effort")), "{plain:?}");
        let chosen = args(engine.with_effort(Some("xhigh")));
        assert_eq!(chosen, [plain, vec!["--effort=xhigh".into()]].concat());
        let default_model = args(Engine::new(Backend::Claude, None).with_effort(Some("low")));
        assert!(default_model.contains(&"--effort=low".into()));
        assert!(!default_model.iter().any(|arg| arg.starts_with("--model")));
    }

    #[test]
    fn stream_becomes_events_and_readable_log() {
        let mut stream = Stream::new(Backend::Claude, None);
        let (mut log, mut events) = (String::new(), vec![]);
        let usage = json!({"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 999});
        for line in [
            json!({"type": "system", "subtype": "init", "model": "claude-x"}),
            json!({"type": "assistant", "message": {"id": "m1", "usage": usage, "content": [
                {"type": "text", "text": "Voy"}]}}),
            json!({"type": "assistant", "message": {"id": "m1", "usage": usage, "content": [
                {"type": "tool_use", "id": "t1", "name": "Bash",
                 "input": {"command": "cargo test\nrm x"}}]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "is_error": true,
                 "content": [{"type": "text", "text": "falló"}]}]}}),
            json!({"type": "assistant", "message": {"id": "m2", "usage": usage, "content": []}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Listo",
                   "total_cost_usd": 0.25, "usage": {"input_tokens": 40}}),
        ] {
            let (text, new) = stream.line(line.to_string().as_bytes());
            log.push_str(&text);
            events.extend(new);
        }
        log.push_str(&stream.line(b"no es json").0);
        assert_eq!(log, "modelo: claude-x\nVoy\n▶ Bash: cargo test\n  ✗ falló\nno es json\n");
        let used = |tokens, cost_usd| RunEvent::Spent(Spent { tokens: Some(tokens), cost_usd });
        let id = || "t1".to_owned();
        assert_eq!(
            events,
            [
                RunEvent::Model("claude-x".into()),
                RunEvent::Text("Voy".into()),
                used(15, None),
                RunEvent::StepStarted {
                    id: id(),
                    tool: "Bash".into(),
                    detail: "cargo test".into()
                },
                used(15, None),
                RunEvent::StepEnded { id: id(), failed: true },
                used(30, None),
                used(40, Some(0.25)),
            ]
        );
        assert_eq!(stream.outcome(Some(0), "").unwrap(), "Listo");
    }

    #[test]
    fn a_subagent_in_the_background_works_until_claude_says_it_is_done() {
        let mut stream = Stream::new(Backend::Claude, None);
        let call = |id: &str| {
            json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Agent", "input": {"description": id}}]}})
        };
        let task = |id: &str, kind: &str| {
            json!({"type": "system", "subtype": "task_started",
            "tool_use_id": id, "task_type": kind, "is_backgrounded": kind == "local_agent"})
        };
        let result = |id: &str| {
            json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
        };
        let done = |id: &str, status: &str| {
            json!({"type": "system", "status": status,
            "subtype": "task_notification", "tool_use_id": id})
        };
        let mut hear = |line: Value| {
            let (_, events) = stream.line(line.to_string().as_bytes());
            crate::engines::tests::steps(&events)
        };
        for line in [call("a"), task("a", "local_agent"), call("b"), task("b", "local_agent")] {
            assert!(hear(line).iter().all(|step| step == "+Agent"));
        }
        assert!(hear(result("a")).is_empty() && hear(result("b")).is_empty());
        assert_eq!(hear(done("b", "failed")), ["mal"]);
        assert_eq!(hear(done("a", "completed")), ["ok"]);
        assert!(hear(done("a", "completed")).is_empty());
        hear(call("c"));
        hear(task("c", "local_bash"));
        assert_eq!(hear(result("c")), ["ok"]);
    }

    #[test]
    fn failures_are_explained() {
        let run = |line: Value, code| {
            let mut stream = Stream::new(Backend::Claude, None);
            stream.line(line.to_string().as_bytes());
            crate::problem::said(stream.outcome(code, "cola").unwrap_err())
        };
        let result = |subtype: &str, text: &str| json!({"type": "result", "subtype": subtype, "is_error": true, "result": text});
        assert!(run(result("success", "límite de uso"), Some(1)).contains("límite de uso"));
        assert!(run(result("error_max_turns", ""), Some(0)).contains("error_max_turns"));
        assert!(run(result("success", "OAuth token has expired"), Some(1)).contains("caducado"));
        assert!(run(json!({}), Some(0)).contains("sin dar un resultado"));
        let good = json!({"type": "result", "subtype": "success", "result": "ok"});
        assert!(run(good, Some(3)).contains("código 3"));
    }
}
