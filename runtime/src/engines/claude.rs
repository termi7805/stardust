use std::collections::{HashMap, HashSet};

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::{Backend, Engine, PermissionDecision, PermissionMode};

use super::{Launch, Parser, Progress, enter, sum, usd};
use crate::{sandbox::Tools, text};

pub fn launch(
    tools: &Tools,
    engine: &Engine,
    mode: PermissionMode,
    place: &str,
    prompt: &str,
) -> Result<Launch> {
    let model = engine.model.as_deref();
    let perm_flag = match mode {
        PermissionMode::Sandbox | PermissionMode::FullAccess => {
            "--permission-mode=bypassPermissions"
        }
        PermissionMode::Ask => "--permission-mode=default",
        PermissionMode::Automatic => "--permission-mode=auto",
    };
    let mut args: Vec<String> = [
        "--print",
        "--output-format=stream-json",
        "--verbose",
        perm_flag,
        "--strict-mcp-config",
        "--no-session-persistence",
        "--no-chrome",
    ]
    .map(Into::into)
    .into();
    if mode.asks() {
        args.push("--permission-prompt-tool=stdio".into());
        if !prompt.is_empty() {
            args.push("--input-format=stream-json".into());
        }
    }
    args.push(format!("--append-system-prompt={}", place));
    args.extend(model.map(|m| format!("--model={m}")));
    args.extend(engine.effort.as_ref().map(|effort| format!("--effort={effort}")));
    let input = if mode.asks() && !prompt.is_empty() {
        let msg = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] },
        });
        format!("{msg}\n")
    } else {
        prompt.into()
    };
    let launch = Launch {
        args,
        input,
        env: vec![
            ("CLAUDE_CONFIG_DIR", tools.home.join(".stardust/.claude").into()),
            ("ANTHROPIC_CONFIG_DIR", tools.home.join(".stardust/.anthropic").into()),
            ("ENABLE_CLAUDEAI_MCP_SERVERS", "false".into()),
            ("DISABLE_AUTOUPDATER", "1".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ],
        without_keychain: cfg!(target_os = "macos"),
        ..Launch::default()
    };
    enter(tools, Backend::Claude, launch)
}

fn allowance(tool: &str, input: &Value) -> String {
    if matches!(tool, "Edit" | "MultiEdit" | "NotebookEdit" | "Write") {
        return tool.to_owned();
    }
    let mut input = input.clone();
    if let Some(fields) = input.as_object_mut() {
        fields.remove("description");
    }
    format!("{tool}\n{input}")
}

#[derive(Default)]
pub(crate) struct ClaudePermissions {
    pending: HashMap<String, (String, Value)>,
    allowed: HashSet<String>,
    output: String,
}

impl ClaudePermissions {
    pub fn handle(&mut self, event: &Value) -> Option<(String, String, String, bool)> {
        if event["type"] != "control_request" {
            return None;
        }
        let req_id = event["request_id"].as_str()?;
        let req = &event["request"];
        if req["subtype"] != "can_use_tool" {
            let reply = json!({
                "type": "control_response",
                "response": {
                    "subtype": "error",
                    "request_id": req_id,
                    "error": "unsupported control request",
                },
            });
            self.output.push_str(&reply.to_string());
            self.output.push('\n');
            return None;
        }
        let tool_name = req["tool_name"].as_str().unwrap_or("tool").to_owned();
        let input = req["input"].clone();
        if self.allowed.contains(&allowance(&tool_name, &input)) {
            self.send_allow(req_id, input);
            return None;
        }
        let tool = text::one_line(&tool_name, 100);
        let detail = super::asked(&input);
        self.pending.insert(req_id.to_owned(), (tool_name, input));
        Some((req_id.to_owned(), tool, detail, true))
    }

    pub fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        let Some((tool_name, input)) = self.pending.remove(id) else {
            return false;
        };
        match decision {
            PermissionDecision::AllowOnce => self.send_allow(id, input),
            PermissionDecision::AllowSession => {
                self.allowed.insert(allowance(&tool_name, &input));
                self.send_allow(id, input);
            }
            PermissionDecision::Deny => self.send_deny(id),
        }
        true
    }

    pub fn deny_all(&mut self) {
        let all: Vec<_> = self.pending.drain().collect();
        for (id, _) in all {
            self.send_deny(&id);
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    fn send_allow(&mut self, id: &str, input: Value) {
        let reply = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": id,
                "response": {
                    "behavior": "allow",
                    "updatedInput": input,
                },
            },
        });
        self.output.push_str(&reply.to_string());
        self.output.push('\n');
    }

    fn send_deny(&mut self, id: &str) {
        let reply = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": id,
                "response": {
                    "behavior": "deny",
                    "message": "Permission denied by user",
                },
            },
        });
        self.output.push_str(&reply.to_string());
        self.output.push('\n');
    }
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
    permissions: ClaudePermissions,
    active: bool,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        if let Some((id, tool, detail, allow_session)) = self.permissions.handle(event) {
            self.active = true;
            progress.permission_request(id, tool, detail, allow_session);
            return;
        }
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
            Some("result") => {
                self.active = false;
                self.result(event, progress);
            }
            _ => {}
        }
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        self.permissions.decide(id, decision)
    }

    fn deny_pending(&mut self) {
        self.permissions.deny_all();
    }

    fn reply(&mut self) -> String {
        self.permissions.output()
    }

    fn listening(&self) -> bool {
        self.active || self.permissions.has_pending()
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
        let tools = Tools::simulated(dir.path());
        crate::accounts::save_key(&tools, Backend::Claude, "sk-de-prueba").unwrap();
        let args =
            |engine: Engine| launch(&tools, &engine, PermissionMode::Sandbox, "", "").unwrap().args;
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
        let mut stream = Stream::new(Backend::Claude, None, None);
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
        let mut stream = Stream::new(Backend::Claude, None, None);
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
            let mut stream = Stream::new(Backend::Claude, None, None);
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

    #[test]
    fn claude_permissions_allow_session_deny_and_reject_unknown() {
        let mut perms = ClaudePermissions::default();
        let req = |id: &str, tool: &str, cmd: &str| {
            json!({
                "type": "control_request",
                "request_id": id,
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": tool,
                    "input": { "command": cmd }
                }
            })
        };

        let got = perms.handle(&req("r1", "Bash", "ls")).unwrap();
        assert_eq!(got, ("r1".into(), "Bash".into(), "ls".into(), true));
        assert!(perms.decide("r1", PermissionDecision::AllowSession));
        let out: Value = serde_json::from_str(perms.output().trim()).unwrap();
        assert_eq!(out["response"]["response"]["behavior"], "allow");

        assert!(perms.handle(&req("r5", "Bash", "ls -a")).is_some());
        perms.deny_all();
        perms.output();
        assert!(perms.handle(&req("r2", "Bash", "ls")).is_none());
        let out: Value = serde_json::from_str(perms.output().trim()).unwrap();
        assert_eq!(out["response"]["request_id"], "r2");
        assert_eq!(out["response"]["response"]["behavior"], "allow");

        let long = format!("ls\nrm -rf x\n{}", "é".repeat(2000));
        let (_, _, detail, _) = perms.handle(&req("r6", "Bash", &long)).unwrap();
        assert!(detail.starts_with("ls\nrm -rf x\n") && detail.ends_with(']'));
        perms.deny_all();
        perms.output();

        assert!(perms.handle(&req("r3", "Edit", "a.rs")).is_some());
        perms.deny_all();
        let out: Value = serde_json::from_str(perms.output().trim()).unwrap();
        assert_eq!(out["response"]["request_id"], "r3");
        assert_eq!(out["response"]["response"]["behavior"], "deny");

        let unknown = json!({
            "type": "control_request",
            "request_id": "r4",
            "request": { "subtype": "unknown_hook" }
        });
        assert!(perms.handle(&unknown).is_none());
        let out: Value = serde_json::from_str(perms.output().trim()).unwrap();
        assert_eq!(out["response"]["subtype"], "error");
        assert_eq!(out["response"]["request_id"], "r4");
    }
}
