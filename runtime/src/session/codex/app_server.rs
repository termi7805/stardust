use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
};

use serde_json::{Value, json};
use stardust_core::{Attachment, Failure, PermissionDecision, Problem, Spent};

use crate::{engines, text};

const MAX_ERROR: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reviewer {
    User,
    Guardian,
}

impl Reviewer {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Guardian => "guardian_subagent",
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum AppUpdate {
    Started(String),
    Text { text: String, new: bool },
    ToolStarted { id: String, tool: String, detail: String },
    ToolEnded { id: String, output: String, failed: bool },
    PermissionRequest { id: String, tool: String, detail: String, allow_session: bool },
    Usage(u64),
    TurnEnded { spent: Spent, error: Option<Failure> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Call {
    Initialize,
    Thread,
    Turn,
}

struct QueuedTurn {
    text: String,
    files: Vec<Attachment>,
}

struct PendingApproval {
    rpc_id: Value,
}

pub(crate) struct AppServer {
    pub cwd: PathBuf,
    model: Option<String>,
    effort: Option<String>,
    resume: Option<String>,
    reviewer: Reviewer,
    thread_id: Option<String>,
    turn_id: Option<String>,
    queued: VecDeque<QueuedTurn>,
    asked: Option<(i64, Call)>,
    calls: i64,
    perm_seq: u64,
    pending_approvals: HashMap<String, PendingApproval>,
    open_items: HashSet<String>,
    streamed_items: HashSet<String>,
    last_text: String,
    tokens: u64,
    ready: bool,
    in_turn: bool,
    broken: bool,
    output: String,
}

impl AppServer {
    pub fn new(
        model: Option<&str>,
        effort: Option<&str>,
        resume: Option<&str>,
        reviewer: Reviewer,
    ) -> Self {
        Self {
            cwd: PathBuf::new(),
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            resume: resume.map(str::to_owned),
            reviewer,
            thread_id: None,
            turn_id: None,
            queued: VecDeque::new(),
            asked: None,
            calls: 0,
            perm_seq: 0,
            pending_approvals: HashMap::new(),
            open_items: HashSet::new(),
            streamed_items: HashSet::new(),
            last_text: String::new(),
            tokens: 0,
            ready: false,
            in_turn: false,
            broken: false,
            output: String::new(),
        }
    }

    pub fn prompt(&mut self, text: &str, files: &[Attachment]) {
        self.queued.push_back(QueuedTurn { text: text.to_owned(), files: files.to_vec() });
        self.advance();
    }

    pub fn output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    pub fn busy(&self) -> bool {
        !self.broken
            && (self.asked.is_some()
                || self.in_turn
                || !self.queued.is_empty()
                || !self.pending_approvals.is_empty())
    }

    pub fn broken(&self) -> bool {
        self.broken
    }

    pub fn last_text(&self) -> &str {
        &self.last_text
    }

    pub fn interrupt(&mut self) -> Option<String> {
        let thread = self.thread_id.as_deref()?;
        let turn = self.turn_id.as_deref()?;
        self.calls += 1;
        let msg = json!({
            "jsonrpc": "2.0",
            "id": self.calls,
            "method": "turn/interrupt",
            "params": { "threadId": thread, "turnId": turn },
        });
        Some(format!("{msg}\n"))
    }

    pub fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        let Some(pending) = self.pending_approvals.remove(id) else {
            return false;
        };
        let label = match decision {
            PermissionDecision::AllowOnce => "accept",
            PermissionDecision::AllowSession => "acceptForSession",
            PermissionDecision::Deny => "decline",
        };
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": pending.rpc_id,
            "result": { "decision": label },
        }));
        true
    }

    pub fn deny_all_pending(&mut self) {
        let all: Vec<_> = self.pending_approvals.drain().collect();
        for (_, pending) in all {
            self.send(&json!({
                "jsonrpc": "2.0",
                "id": pending.rpc_id,
                "result": { "decision": "decline" },
            }));
        }
    }

    pub fn receive(&mut self, message: &Value) -> Vec<AppUpdate> {
        match message["method"].as_str() {
            Some(method) if !message["id"].is_null() => self.server_request(method, message),
            Some(method) => self.notification(method, &message["params"]),
            None => match self.asked {
                Some((id, call)) if message["id"] == id => {
                    self.asked = None;
                    let updates = self.response(call, message);
                    self.advance();
                    updates
                }
                _ => vec![],
            },
        }
    }

    fn advance(&mut self) {
        if self.broken || self.asked.is_some() || self.in_turn {
            return;
        }
        if !self.ready {
            self.request(
                Call::Initialize,
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "stardust",
                        "title": "Stardust",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            );
            return;
        }
        let Some(thread_id) = self.thread_id.clone() else {
            return;
        };
        let Some(turn) = self.queued.pop_front() else {
            return;
        };
        let mut input = vec![];
        if !turn.text.is_empty() || turn.files.is_empty() {
            input.push(json!({ "type": "text", "text": turn.text }));
        }
        for file in &turn.files {
            input.push(json!({ "type": "localImage", "path": file.path.display().to_string() }));
        }
        let mut params = json!({
            "threadId": thread_id,
            "input": input,
        });
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        self.last_text.clear();
        self.streamed_items.clear();
        self.open_items.clear();
        self.in_turn = true;
        self.request(Call::Turn, "turn/start", params);
    }

    fn request(&mut self, call: Call, method: &str, params: Value) {
        self.calls += 1;
        self.asked = Some((self.calls, call));
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": self.calls,
            "method": method,
            "params": params,
        }));
    }

    fn send(&mut self, value: &Value) {
        self.output.push_str(&value.to_string());
        self.output.push('\n');
    }

    fn response(&mut self, call: Call, message: &Value) -> Vec<AppUpdate> {
        if let Some(error) = message.get("error") {
            let reason = error["message"].as_str().unwrap_or("?");
            let failure = Failure::other(text::truncate(text::clean(reason), MAX_ERROR));
            self.broken |= call != Call::Turn;
            self.in_turn = false;
            return vec![AppUpdate::TurnEnded { spent: Spent::default(), error: Some(failure) }];
        }
        let result = &message["result"];
        match call {
            Call::Initialize => {
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "method": "initialized",
                    "params": {},
                }));
                let mut params = json!({
                    "cwd": self.cwd.display().to_string(),
                    "approvalPolicy": "on-request",
                    "approvalsReviewer": self.reviewer.as_str(),
                    "sandbox": "workspace-write",
                });
                if let Some(model) = &self.model {
                    params["model"] = json!(model);
                }
                let method = match self.resume.take() {
                    Some(id) => {
                        params["threadId"] = json!(id);
                        "thread/resume"
                    }
                    None => "thread/start",
                };
                self.request(Call::Thread, method, params);
                vec![]
            }
            Call::Thread => {
                let id = result["thread"]["id"]
                    .as_str()
                    .or(result["threadId"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                if id.is_empty() {
                    self.broken = true;
                    return vec![AppUpdate::TurnEnded {
                        spent: Spent::default(),
                        error: Some(Failure::other("codex app-server returned no thread id")),
                    }];
                }
                self.thread_id = Some(id.clone());
                self.ready = true;
                vec![AppUpdate::Started(id)]
            }
            Call::Turn => {
                if let Some(id) = result["turn"]["id"].as_str() {
                    self.turn_id = Some(id.to_owned());
                }
                vec![]
            }
        }
    }

    fn server_request(&mut self, method: &str, message: &Value) -> Vec<AppUpdate> {
        let rpc_id = message["id"].clone();
        let params = &message["params"];
        let more: Vec<_> = ["networkApprovalContext", "additionalPermissions"]
            .into_iter()
            .filter(|key| !params[key].is_null())
            .map(|key| format!("{key}: {}", params[key]))
            .collect();
        let (tool, detail) = match method {
            "item/commandExecution/requestApproval" | "execCommandApproval" => {
                let detail = command_detail(&params["command"])
                    .or_else(|| params["reason"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| params.to_string());
                let told: Vec<_> = more.iter().cloned().chain([detail]).collect();
                ("Bash", engines::whole(&told.join("\n")))
            }
            "item/fileChange/requestApproval" | "applyPatchApproval" => {
                let told = [
                    file_change_detail(params),
                    params["grantRoot"].as_str().map(str::to_owned),
                    params["reason"].as_str().map(str::to_owned),
                ];
                let told: Vec<_> = told.into_iter().flatten().collect();
                let detail = if told.is_empty() { params.to_string() } else { told.join("\n") };
                ("Edit", engines::whole(&detail))
            }
            _ => {
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32601, "message": "unsupported approval request" },
                }));
                return vec![];
            }
        };
        self.perm_seq += 1;
        let id = format!("codex-perm-{}", self.perm_seq);
        self.pending_approvals.insert(id.clone(), PendingApproval { rpc_id });
        vec![AppUpdate::PermissionRequest {
            id,
            tool: tool.to_owned(),
            detail,
            allow_session: more.is_empty(),
        }]
    }

    fn notification(&mut self, method: &str, params: &Value) -> Vec<AppUpdate> {
        match method {
            "turn/started" => {
                if let Some(id) = params["turn"]["id"].as_str() {
                    self.turn_id = Some(id.to_owned());
                }
                vec![]
            }
            "item/agentMessage/delta" => {
                let Some(delta) = params["delta"].as_str() else { return vec![] };
                let item_id = params["itemId"].as_str().unwrap_or_default().to_owned();
                let new = self.streamed_items.insert(item_id);
                self.last_text.push_str(delta);
                vec![AppUpdate::Text { text: text::reveal(delta), new }]
            }
            "item/started" => {
                let item = &params["item"];
                self.start_item(item).into_iter().collect()
            }
            "item/completed" => {
                let item = &params["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
                if matches!(kind, "agentMessage" | "agent_message") {
                    if self.streamed_items.contains(&id) {
                        return vec![];
                    }
                    let said = item["text"].as_str().unwrap_or_default();
                    if said.trim().is_empty() {
                        return vec![];
                    }
                    self.last_text = said.trim().to_owned();
                    return vec![AppUpdate::Text { text: text::reveal(said.trim()), new: true }];
                }
                let mut updates: Vec<_> = self.start_item(item).into_iter().collect();
                if self.open_items.remove(&id) {
                    let output = item["aggregatedOutput"]
                        .as_str()
                        .or(item["aggregated_output"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                    updates.push(AppUpdate::ToolEnded { id, output, failed });
                }
                updates
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"]["last"];
                let total = token_count(usage)
                    .or_else(|| token_count(&params["tokenUsage"]["total"]))
                    .or_else(|| token_count(&params["usage"]));
                if let Some(tokens) = total.filter(|n| *n > 0) {
                    self.tokens = self.tokens.max(tokens);
                    return vec![AppUpdate::Usage(self.tokens)];
                }
                vec![]
            }
            "turn/completed" => {
                self.in_turn = false;
                self.turn_id = None;
                if matches!(self.asked, Some((_, Call::Turn))) {
                    self.asked = None;
                }
                let turn = &params["turn"];
                let status = turn["status"].as_str().unwrap_or("completed");
                let error = match status {
                    "completed" => None,
                    "interrupted" => Some(Problem::Stopped.into()),
                    _ => {
                        let msg = turn["error"]["message"].as_str().unwrap_or("turn failed");
                        Some(Failure::other(text::truncate(text::clean(msg), MAX_ERROR)))
                    }
                };
                let spent = Spent { tokens: Some(self.tokens).filter(|n| *n > 0), cost_usd: None };
                self.tokens = 0;
                let mut updates: Vec<_> = self
                    .open_items
                    .drain()
                    .map(|id| AppUpdate::ToolEnded {
                        id,
                        output: String::new(),
                        failed: error.is_some(),
                    })
                    .collect();
                updates.push(AppUpdate::TurnEnded { spent, error });
                self.advance();
                updates
            }
            "error" => {
                let msg = params["error"]["message"]
                    .as_str()
                    .or(params["message"].as_str())
                    .unwrap_or("?");
                if params["willRetry"] == true {
                    return vec![];
                }
                self.in_turn = false;
                let error = Failure::other(text::truncate(text::clean(msg), MAX_ERROR));
                vec![AppUpdate::TurnEnded { spent: Spent::default(), error: Some(error) }]
            }
            _ => vec![],
        }
    }

    fn start_item(&mut self, item: &Value) -> Option<AppUpdate> {
        let (tool, detail_val) = match item["type"].as_str()? {
            "commandExecution" | "command_execution" => ("Bash", &item["command"]),
            "fileChange" | "file_change" => ("Edit", &item["changes"][0]["path"]),
            "mcpToolCall" | "mcp_tool_call" => ("MCP", &item["tool"]),
            "webSearch" | "web_search" => ("WebSearch", &item["query"]),
            "collabToolCall" | "collab_tool_call" => ("Agent", &item["prompt"]),
            _ => return None,
        };
        let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
        if id.is_empty() || !self.open_items.insert(id.clone()) {
            return None;
        }
        let detail = if detail_val.is_null() {
            String::new()
        } else {
            command_detail(detail_val).unwrap_or_else(|| engines::detail(detail_val))
        };
        Some(AppUpdate::ToolStarted {
            id,
            tool: tool.to_owned(),
            detail: text::one_line(&detail, 200),
        })
    }
}

fn command_detail(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_owned());
    }
    let arr = val.as_array()?;
    let parts: Vec<_> = arr.iter().filter_map(Value::as_str).collect();
    if parts.is_empty() {
        return None;
    }
    match parts[..] {
        [_, flags, script] if flags.starts_with('-') && flags.ends_with('c') => {
            Some(script.to_owned())
        }
        _ => Some(parts.join(" ")),
    }
}

fn file_change_detail(params: &Value) -> Option<String> {
    if let Some(changes) = params["changes"].as_array() {
        let paths: Vec<_> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
        if !paths.is_empty() {
            return Some(paths.join(", "));
        }
    }
    if let Some(obj) = params["fileChanges"].as_object() {
        let paths: Vec<_> = obj.keys().map(String::as_str).collect();
        if !paths.is_empty() {
            return Some(paths.join(", "));
        }
    }
    None
}

fn token_count(usage: &Value) -> Option<u64> {
    let input = usage["inputTokens"].as_u64().or(usage["input_tokens"].as_u64()).unwrap_or(0);
    let cached =
        usage["cachedInputTokens"].as_u64().or(usage["cached_input_tokens"].as_u64()).unwrap_or(0);
    let output = usage["outputTokens"].as_u64().or(usage["output_tokens"].as_u64()).unwrap_or(0);
    let sum = input.saturating_sub(cached).saturating_add(output);
    (sum > 0).then_some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(server: &mut AppServer) -> Vec<Value> {
        server.output().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn handshake_approvals_unknown_requests_and_turn_completion() {
        let mut server = AppServer::new(Some("gpt-5"), Some("high"), None, Reviewer::User);
        server.cwd = "/repo".into();
        server.prompt("fix the bug", &[]);

        let out = sent(&mut server);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], "initialize");

        server.receive(&json!({ "id": 1, "result": { "userAgent": "codex/1.0" } }));
        let out = sent(&mut server);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["method"], "initialized");
        assert_eq!(out[1]["method"], "thread/start");
        assert_eq!(out[1]["params"]["approvalPolicy"], "on-request");
        assert_eq!(out[1]["params"]["approvalsReviewer"], "user");
        assert_eq!(out[1]["params"]["sandbox"], "workspace-write");
        assert_eq!(out[1]["params"]["model"], "gpt-5");

        let updates =
            server.receive(&json!({ "id": 2, "result": { "thread": { "id": "thr_1" } } }));
        assert_eq!(updates, [AppUpdate::Started("thr_1".into())]);
        let out = sent(&mut server);
        assert_eq!(out[0]["method"], "turn/start");
        assert_eq!(out[0]["params"]["threadId"], "thr_1");
        assert_eq!(out[0]["params"]["effort"], "high");

        let updates = server.receive(&json!({
            "id": 99,
            "method": "item/commandExecution/requestApproval",
            "params": { "command": ["sh", "-lc", "cargo test"] }
        }));
        assert_eq!(
            updates,
            [AppUpdate::PermissionRequest {
                id: "codex-perm-1".into(),
                tool: "Bash".into(),
                detail: "cargo test".into(),
                allow_session: true,
            }]
        );
        assert!(sent(&mut server).is_empty());
        assert!(server.decide("codex-perm-1", PermissionDecision::AllowOnce));
        let out = sent(&mut server);
        assert_eq!(out[0]["id"], 99);
        assert_eq!(out[0]["result"]["decision"], "accept");

        let updates = server.receive(&json!({
            "id": 100,
            "method": "item/fileChange/requestApproval",
            "params": { "reason": "write src/lib.rs" }
        }));
        assert_eq!(updates.len(), 1);
        server.deny_all_pending();
        let out = sent(&mut server);
        assert_eq!(out[0]["id"], 100);
        assert_eq!(out[0]["result"]["decision"], "decline");

        assert!(
            server
                .receive(&json!({ "id": 101, "method": "unknown/request", "params": {} }))
                .is_empty()
        );
        let out = sent(&mut server);
        assert_eq!(out[0]["id"], 101);
        assert_eq!(out[0]["error"]["code"], -32601);

        let updates = server.receive(&json!({
            "method": "item/agentMessage/delta",
            "params": { "itemId": "m1", "delta": "All fixed." }
        }));
        assert_eq!(updates, [AppUpdate::Text { text: "All fixed.".into(), new: true }]);

        let updates = server.receive(&json!({
            "method": "turn/completed",
            "params": { "turn": { "id": "turn_1", "status": "completed" } }
        }));
        assert_eq!(updates, [AppUpdate::TurnEnded { spent: Spent::default(), error: None }]);
        assert!(!server.busy());
    }

    #[test]
    fn automatic_mode_uses_guardian_subagent_and_resume_uses_thread_resume() {
        let mut server = AppServer::new(None, None, Some("thr_old"), Reviewer::Guardian);
        server.cwd = "/repo".into();
        server.prompt("continue", &[]);
        sent(&mut server);
        server.receive(&json!({ "id": 1, "result": {} }));
        let out = sent(&mut server);
        assert_eq!(out[1]["method"], "thread/resume");
        assert_eq!(out[1]["params"]["threadId"], "thr_old");
        assert_eq!(out[1]["params"]["approvalsReviewer"], "guardian_subagent");
        assert_eq!(out[1]["params"]["approvalPolicy"], "on-request");
    }
}
