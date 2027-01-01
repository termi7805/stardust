use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Read,
    path::{Path, PathBuf},
};

use agent_client_protocol_schema::{
    ProtocolVersion,
    v1::{
        BlobResourceContents, CLIENT_METHOD_NAMES, ClientRequest, Content, ContentBlock,
        ContentChunk, EmbeddedResource, EmbeddedResourceResource, Error, ErrorCode, ImageContent,
        Implementation, InitializeRequest, InitializeResponse, JsonRpcMessage, MessageId,
        NewSessionRequest, NewSessionResponse, PermissionOptionId, PermissionOptionKind,
        PromptCapabilities, PromptRequest, PromptResponse, Request, RequestId,
        RequestPermissionOutcome, RequestPermissionResponse, Response, ResumeSessionRequest,
        SelectedPermissionOutcome, SessionId, SessionUpdate, SetSessionConfigOptionRequest,
        StopReason, ToolCallContent, ToolCallId, ToolCallStatus, ToolCallUpdate,
    },
};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stardust_core::PermissionDecision;
use stardust_system::files::{self, peek};

use crate::{engines, session::Message as Prompt, text};

const MODEL_OPTION: &str = "model";
const SUBAGENT: &str = "invoke_subagent";
const WARNING: &str = "\n⚠ ";
const MAX_INLINE: u64 = 14 << 20;
const PDF: &str = "application/pdf";

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    Started(String),
    Model(String),
    Text { text: String, new: bool },
    Commands(Vec<(String, Option<String>)>),
    Tool { id: String, name: String, input: Value },
    ToolEnded { id: String, output: String, failed: bool },
    PermissionRequest { id: String, tool: String, detail: String, allow_session: bool },
    Usage(u64),
    Ended(Result<String, String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Call {
    Initialize,
    Open,
    Model,
    Prompt,
}

struct PendingPermission {
    rpc_id: RequestId,
    options: Vec<(PermissionOptionId, PermissionOptionKind)>,
}

#[derive(Default)]
pub(crate) struct Client {
    pub cwd: PathBuf,
    auto_approve: bool,
    model: Option<String>,
    resume: Option<String>,
    session: Option<SessionId>,
    prompts: VecDeque<Prompt>,
    inlined: Option<Prompt>,
    takes: PromptCapabilities,
    asked: Option<(i64, Call)>,
    calls: i64,
    perm_seq: u64,
    pending_permissions: HashMap<String, PendingPermission>,
    ready: bool,
    broken: bool,
    working: bool,
    output: String,
    tools: HashSet<ToolCallId>,
    subagents: Vec<ToolCallId>,
    message: Option<Message>,
    compaction: Option<String>,
}

struct Message {
    id: Option<MessageId>,
    text: String,
    warning: bool,
}

impl Client {
    pub fn new(model: Option<&str>, resume: Option<&str>) -> Self {
        let own = |text: Option<&str>| text.map(str::to_owned);
        Self { model: own(model), resume: own(resume), ..Self::default() }
    }

    pub fn with_auto_approve(mut self, auto_approve: bool) -> Self {
        self.auto_approve = auto_approve;
        self
    }

    pub fn prompt(&mut self, text: &str) {
        self.attach(text.into());
    }

    pub fn attach(&mut self, prompt: Prompt) {
        self.prompts.push_back(prompt);
        self.advance();
    }

    pub fn output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    pub fn busy(&self) -> bool {
        !self.broken
            && (self.asked.is_some()
                || !self.prompts.is_empty()
                || !self.pending_permissions.is_empty())
    }

    pub fn decide_permission(&mut self, id: &str, decision: PermissionDecision) -> bool {
        let Some(pending) = self.pending_permissions.remove(id) else {
            return false;
        };
        let outcome = select_option(&pending.options, decision);
        let result = RequestPermissionResponse::new(outcome);
        self.send(Response::<RequestPermissionResponse, Error>::Result {
            id: pending.rpc_id,
            result,
        });
        true
    }

    pub fn deny_all_pending(&mut self) {
        let all: Vec<_> = self.pending_permissions.drain().collect();
        for (_, pending) in all {
            let outcome = select_option(&pending.options, PermissionDecision::Deny);
            let result = RequestPermissionResponse::new(outcome);
            self.send(Response::<RequestPermissionResponse, Error>::Result {
                id: pending.rpc_id,
                result,
            });
        }
    }

    pub fn broken(&self) -> bool {
        self.broken
    }

    pub fn working(&self) -> bool {
        self.working
    }

    pub fn receive(&mut self, message: &Value) -> Vec<Update> {
        match message["method"].as_str() {
            Some(method) if !message["id"].is_null() => self.answer(method, message),
            Some(method) if method == CLIENT_METHOD_NAMES.session_update => {
                self.update(&message["params"]["update"])
            }
            Some(_) => vec![],
            None => match self.asked {
                Some((id, call)) if message["id"] == id => {
                    self.asked = None;
                    let updates = self.answered(call, message);
                    self.advance();
                    updates
                }
                _ => vec![],
            },
        }
    }

    fn advance(&mut self) {
        if self.broken || self.asked.is_some() {
            return;
        }
        if !self.ready {
            let client = Implementation::new("stardust", env!("CARGO_PKG_VERSION"));
            let request = InitializeRequest::new(ProtocolVersion::V1)
                .client_info(client.title("Stardust".to_owned()));
            self.call(Call::Initialize, ClientRequest::InitializeRequest(request));
        } else if let Some(session) = self.session.clone()
            && let Some(prompt) = self.prompts.pop_front()
        {
            let blocks = blocks(&prompt, &self.takes);
            self.inlined = (blocks.len() > 1).then_some(prompt);
            let request = PromptRequest::new(session, blocks);
            self.message = None;
            self.compaction = None;
            self.call(Call::Prompt, ClientRequest::PromptRequest(request));
        }
    }

    fn call(&mut self, call: Call, request: ClientRequest) {
        self.calls += 1;
        self.asked = Some((self.calls, call));
        let method = request.method().into();
        self.send(Request { id: self.calls.into(), method, params: Some(request) });
    }

    fn send(&mut self, message: impl Serialize) {
        let message = serde_json::to_string(&JsonRpcMessage::wrap(message));
        self.output.push_str(&message.expect("ACP messages are valid JSON"));
        self.output.push('\n');
    }

    fn answer(&mut self, method: &str, request: &Value) -> Vec<Update> {
        let Ok(id) = RequestId::deserialize(&request["id"]) else { return vec![] };
        if method != CLIENT_METHOD_NAMES.session_request_permission {
            self.send(Response::<(), Error>::Error { id, error: Error::method_not_found() });
            return vec![];
        }
        let params = &request["params"];
        if self.auto_approve {
            let result = RequestPermissionResponse::new(permission(params));
            self.send(Response::<RequestPermissionResponse, Error>::Result { id, result });
            return vec![];
        }
        let call = ToolCallUpdate::deserialize(&params["toolCall"]);
        let question = call.as_ref().is_ok_and(|c| c.tool_call_id.0.starts_with("interaction_"));
        let options = parse_options(params);
        let has_allow = options.iter().any(|(_, kind)| {
            matches!(kind, PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways)
        });
        if question || !has_allow {
            let result = RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled);
            self.send(Response::<RequestPermissionResponse, Error>::Result { id, result });
            return vec![];
        }
        self.perm_seq += 1;
        let perm_id = format!("acp-perm-{}", self.perm_seq);
        let allow_session =
            options.iter().any(|(_, kind)| *kind == PermissionOptionKind::AllowAlways);
        let tool_call = &params["toolCall"];
        let tool_raw = tool_call["name"]
            .as_str()
            .or(tool_call["title"].as_str())
            .or(tool_call["kind"].as_str())
            .unwrap_or("tool");
        let tool = text::one_line(tool_raw, 100);
        let detail = if !tool_call["rawInput"].is_null() {
            engines::asked(&tool_call["rawInput"])
        } else {
            engines::whole(tool_call["title"].as_str().unwrap_or_default())
        };
        self.pending_permissions.insert(perm_id.clone(), PendingPermission { rpc_id: id, options });
        vec![Update::PermissionRequest { id: perm_id, tool, detail, allow_session }]
    }

    fn answered(&mut self, call: Call, message: &Value) -> Vec<Update> {
        let inlined = self.inlined.take();
        if let Some(error) = message.get("error") {
            if let Some(prompt) = inlined
                && error["code"] == i32::from(ErrorCode::InvalidParams)
            {
                self.prompts.push_front(prompt.whole().as_str().into());
                return vec![];
            }
            self.broken |= call != Call::Prompt;
            self.working |= call == Call::Prompt;
            let mut reason = error["message"].as_str().unwrap_or("?").to_owned();
            if let Some(detail) = error["data"].as_str() {
                reason.push_str(&format!(": {detail}"));
            }
            return self.ended(Err(reason));
        }
        let result = &message["result"];
        match call {
            Call::Initialize => {
                let agent = InitializeResponse::deserialize(result).ok();
                let known = agent.filter(|agent| agent.protocol_version == ProtocolVersion::V1);
                let Some(agent) = known else {
                    self.broken = true;
                    let version = &result["protocolVersion"];
                    return self.ended(Err(format!("unsupported ACP protocol version: {version}")));
                };
                self.takes = agent.agent_capabilities.prompt_capabilities;
                let cwd = self.cwd.clone();
                let request = match self.resume.clone() {
                    Some(id) => {
                        ClientRequest::ResumeSessionRequest(ResumeSessionRequest::new(id, cwd))
                    }
                    None => ClientRequest::NewSessionRequest(NewSessionRequest::new(cwd)),
                };
                self.call(Call::Open, request);
                vec![]
            }
            Call::Open => {
                let opened = NewSessionResponse::deserialize(result).map(|r| r.session_id);
                let Some(id) = opened.ok().or(self.resume.take().map(SessionId::from)) else {
                    self.broken = true;
                    return self.ended(Err("session without an id".into()));
                };
                self.session = Some(id.clone());
                let mut updates = vec![Update::Started(id.to_string())];
                if let Some(model) = self.model.as_deref() {
                    let request = SetSessionConfigOptionRequest::new(id, MODEL_OPTION, model);
                    self.call(Call::Model, ClientRequest::SetSessionConfigOptionRequest(request));
                } else {
                    self.ready = true;
                    let model = result["models"]["currentModelId"].as_str();
                    updates.extend(model.map(|model| Update::Model(model.into())));
                }
                updates
            }
            Call::Model => {
                self.ready = true;
                self.model.clone().map(Update::Model).into_iter().collect()
            }
            Call::Prompt => {
                self.working = true;
                let mut updates = vec![];
                let used = tokens(&result["usage"]);
                updates.extend((used > 0).then_some(Update::Usage(used)));
                let last = self.message.take();
                let text = last.as_ref().map(|m| m.text.trim().to_owned()).unwrap_or_default();
                let outcome = match PromptResponse::deserialize(result).map(|r| r.stop_reason) {
                    Ok(StopReason::EndTurn) if last.as_ref().is_some_and(|m| m.warning) => {
                        Err(text.trim_start_matches('⚠').trim().to_owned())
                    }
                    Ok(StopReason::EndTurn) => self.compaction.take().map_or(Ok(text), Err),
                    Ok(StopReason::Refusal) => {
                        updates.extend(self.release(last));
                        Err("quota exhausted or request refused (refusal)".into())
                    }
                    _ => {
                        updates.extend(self.release(last));
                        Err(result["stopReason"].as_str().unwrap_or("?").to_owned())
                    }
                };
                updates.extend(self.ended(outcome));
                updates
            }
        }
    }

    fn ended(&mut self, outcome: Result<String, String>) -> Vec<Update> {
        self.tools.clear();
        let subagents = std::mem::take(&mut self.subagents).into_iter();
        let mut updates: Vec<_> = subagents
            .filter(|_| outcome.is_ok())
            .map(|id| Update::ToolEnded {
                id: id.to_string(),
                output: String::new(),
                failed: false,
            })
            .collect();
        updates.push(Update::Ended(outcome));
        updates
    }

    fn release(&self, message: Option<Message>) -> Option<Update> {
        let message = message.filter(|message| message.warning)?;
        Some(Update::Text { text: message.text, new: true })
    }

    fn update(&mut self, update: &Value) -> Vec<Update> {
        if update["sessionUpdate"] == "tool_call" {
            let call = ToolCallUpdate::deserialize(update);
            return call.map(|call| self.tool(call, true)).unwrap_or_default();
        }
        if update["sessionUpdate"] == "available_commands_update" {
            return commands(&update["availableCommands"]).into_iter().collect();
        }
        let compaction = &update["_meta"]["opencode/compaction"];
        if compaction["status"] == "failed" {
            let reason = compaction["error"]["message"].as_str();
            self.compaction = Some(reason.unwrap_or("compaction failed").into());
        }
        match SessionUpdate::deserialize(update) {
            Ok(SessionUpdate::AgentMessageChunk(chunk)) => self.chunk(chunk),
            Ok(SessionUpdate::ToolCallUpdate(call)) => self.tool(call, false),
            Ok(SessionUpdate::AgentThoughtChunk(_)) => {
                self.working = true;
                vec![]
            }
            Ok(SessionUpdate::UsageUpdate(usage)) => {
                let own = usage.meta.as_ref().and_then(|meta| meta.get("antigravity"));
                let used = own.map_or(0, |own| tokens(&own["turnUsage"]));
                (used > 0).then_some(Update::Usage(used)).into_iter().collect()
            }
            _ => vec![],
        }
    }

    fn chunk(&mut self, chunk: ContentChunk) -> Vec<Update> {
        let ContentBlock::Text(content) = chunk.content else { return vec![] };
        let (id, text) = (chunk.message_id, content.text);
        self.working = true;
        if let Some(message) = &mut self.message
            && id.is_some()
            && message.id == id
        {
            message.text.push_str(&text);
            return if message.warning { vec![] } else { vec![Update::Text { text, new: false }] };
        }
        let warning = text.starts_with(WARNING);
        let before = self.message.replace(Message { id, text: text.clone(), warning });
        let mut updates: Vec<_> = self.release(before).into_iter().collect();
        updates.extend((!warning).then_some(Update::Text { text, new: true }));
        updates
    }

    fn tool(&mut self, call: ToolCallUpdate, new: bool) -> Vec<Update> {
        self.working = true;
        let (id, fields) = (call.tool_call_id, call.fields);
        let mut updates = vec![];
        if self.message.as_ref().is_some_and(|message| message.warning) {
            let message = self.message.take();
            updates.extend(self.release(message));
        }
        if new && self.tools.insert(id.clone()) {
            let name = fields.name.or(fields.title.clone()).unwrap_or_else(|| "?".into());
            if name == SUBAGENT {
                self.subagents.push(id.clone());
            }
            let input = fields.raw_input.unwrap_or_else(|| fields.title.into());
            updates.push(Update::Tool { id: id.to_string(), name, input });
        }
        let failed = fields.status == Some(ToolCallStatus::Failed);
        let ended = failed || fields.status == Some(ToolCallStatus::Completed);
        if ended && self.tools.remove(&id) {
            if !failed && self.subagents.contains(&id) {
                return updates;
            }
            self.subagents.retain(|subagent| *subagent != id);
            let raw = fields.raw_output.unwrap_or_default();
            let output = match fields.content.unwrap_or_default().into_iter().next() {
                Some(ToolCallContent::Content(Content {
                    content: ContentBlock::Text(content),
                    ..
                })) => content.text,
                _ => raw["output"].as_str().or(raw.as_str()).unwrap_or_default().into(),
            };
            updates.push(Update::ToolEnded { id: id.to_string(), output, failed });
        }
        updates
    }
}

fn blocks(prompt: &Prompt, takes: &PromptCapabilities) -> Vec<ContentBlock> {
    let (mut left, mut inline, mut rest) = (MAX_INLINE, vec![], vec![]);
    for file in &prompt.files {
        let content = content(&file.path, left);
        let media = content.as_deref().and_then(media);
        let taken = media.filter(|m| if *m == PDF { takes.embedded_context } else { takes.image });
        let (Some(content), Some(media)) = (content, taken) else {
            rest.push(file.clone());
            continue;
        };
        left -= content.len() as u64;
        let data = BASE64_STANDARD.encode(content);
        inline.push(if media == PDF {
            let uri = format!("file://{}", file.path.display());
            let blob = BlobResourceContents::new(data, uri).mime_type(media.to_owned());
            let blob = EmbeddedResourceResource::BlobResourceContents(blob);
            ContentBlock::Resource(EmbeddedResource::new(blob))
        } else {
            ContentBlock::Image(ImageContent::new(data, media))
        });
    }
    let text = Prompt { text: prompt.text.clone(), files: rest }.whole();
    [text.into()].into_iter().chain(inline).collect()
}

fn content(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = peek(path, false).ok()?;
    let moved = files::real(path).ok()? != path;
    file.metadata().ok().filter(|meta| !moved && meta.is_file() && meta.len() <= max)?;
    let mut content = vec![];
    file.take(max + 1).read_to_end(&mut content).ok()?;
    (content.len() as u64 <= max).then_some(content)
}

fn media(content: &[u8]) -> Option<&'static str> {
    match content {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'%', b'P', b'D', b'F', b'-', ..] => Some(PDF),
        _ => None,
    }
}

fn commands(all: &Value) -> Option<Update> {
    let own = |value: &Value| value.as_str().map(str::to_owned);
    let known = all.as_array()?.iter();
    let known = known.filter_map(|one| Some((own(&one["name"])?, own(&one["description"]))));
    Some(Update::Commands(known.collect()))
}

fn parse_options(params: &Value) -> Vec<(PermissionOptionId, PermissionOptionKind)> {
    params["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let id = PermissionOptionId::deserialize(&option["optionId"]).ok()?;
            let kind = PermissionOptionKind::deserialize(&option["kind"]).ok()?;
            Some((id, kind))
        })
        .collect()
}

fn select_option(
    options: &[(PermissionOptionId, PermissionOptionKind)],
    decision: PermissionDecision,
) -> RequestPermissionOutcome {
    let pick = |wanted: &[PermissionOptionKind]| {
        wanted.iter().find_map(|target| {
            options.iter().find(|(_, kind)| kind == target).map(|(id, _)| id.clone())
        })
    };
    let chosen = match decision {
        PermissionDecision::AllowOnce => pick(&[PermissionOptionKind::AllowOnce]),
        PermissionDecision::AllowSession => {
            pick(&[PermissionOptionKind::AllowAlways, PermissionOptionKind::AllowOnce])
        }
        PermissionDecision::Deny => {
            pick(&[PermissionOptionKind::RejectOnce, PermissionOptionKind::RejectAlways])
        }
    };
    chosen.map_or(RequestPermissionOutcome::Cancelled, |id| {
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
    })
}

fn permission(params: &Value) -> RequestPermissionOutcome {
    let call = ToolCallUpdate::deserialize(&params["toolCall"]);
    let question = call.is_ok_and(|call| call.tool_call_id.0.starts_with("interaction_"));
    if question {
        return RequestPermissionOutcome::Cancelled;
    }
    select_option(&parse_options(params), PermissionDecision::AllowOnce)
}

fn tokens(usage: &Value) -> u64 {
    ["inputTokens", "outputTokens", "thoughtTokens"]
        .iter()
        .filter_map(|key| usage[key].as_u64())
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sent(client: &mut Client) -> Vec<Value> {
        client.output().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn reply(client: &mut Client, result: Value) -> (Vec<Update>, Vec<Value>) {
        let id = client.calls;
        let updates = client.receive(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        (updates, sent(client))
    }

    fn update(client: &mut Client, update: Value) -> Vec<Update> {
        client.receive(&json!({ "method": "session/update", "params": { "update": update } }))
    }

    fn chunk(client: &mut Client, id: &str, text: &str) -> Vec<Update> {
        let content = json!({ "type": "text", "text": text });
        let chunk =
            json!({ "sessionUpdate": "agent_message_chunk", "messageId": id, "content": content });
        update(client, chunk)
    }

    fn talking() -> Client {
        let mut client = Client::new(None, None).with_auto_approve(true);
        client.prompt("uno");
        reply(&mut client, json!({ "protocolVersion": 1 }));
        reply(&mut client, json!({ "sessionId": "s" }));
        client
    }

    #[test]
    fn each_step_waits_for_the_previous_one() {
        let mut client = Client::new(Some("m"), Some("vieja"));
        client.cwd = "/w".into();
        client.prompt("uno");
        client.prompt("dos");
        let start = sent(&mut client);
        assert_eq!((start.len(), &start[0]["method"]), (1, &json!("initialize")));

        let (_, next) = reply(&mut client, json!({ "protocolVersion": 1 }));
        assert_eq!(next[0]["method"], "session/resume");
        assert_eq!(next[0]["params"], json!({"cwd": "/w", "sessionId": "vieja"}));
        let (updates, next) = reply(&mut client, json!({}));
        assert_eq!(updates, [Update::Started("vieja".into())]);
        assert_eq!(next[0]["params"]["value"], "m");
        let (updates, next) = reply(&mut client, json!({}));
        assert_eq!(updates, [Update::Model("m".into())]);
        assert_eq!((next.len(), &next[0]["params"]["prompt"][0]["text"]), (1, &json!("uno")));

        chunk(&mut client, "1", "hecho");
        let (updates, next) = reply(&mut client, json!({ "stopReason": "end_turn" }));
        assert_eq!(updates, [Update::Ended(Ok("hecho".into()))]);
        assert_eq!(next[0]["params"]["prompt"][0]["text"], "dos");
        assert!(client.busy());
        let (updates, next) = reply(&mut client, json!({ "stopReason": "end_turn" }));
        assert_eq!((updates, next), (vec![Update::Ended(Ok(String::new()))], vec![]));
        assert!(!client.busy());
    }

    #[test]
    fn an_error_shown_as_text_is_still_an_error() {
        let mut client = talking();
        let warning = "\n⚠ You have exhausted your quota on this model.\n";
        assert_eq!(chunk(&mut client, "1", warning), []);
        let (updates, _) = reply(&mut client, json!({ "stopReason": "end_turn" }));
        let quota = "You have exhausted your quota on this model.";
        assert_eq!(updates, [Update::Ended(Err(quota.into()))]);

        client.prompt("dos");
        chunk(&mut client, "2", warning);
        let text = |text: &str| Update::Text { text: text.into(), new: true };
        assert_eq!(chunk(&mut client, "3", "sigo"), [text(warning), text("sigo")]);
        let (updates, _) = reply(&mut client, json!({ "stopReason": "end_turn" }));
        assert_eq!(updates, [Update::Ended(Ok("sigo".into()))]);

        client.prompt("tres");
        let (updates, _) = reply(&mut client, json!({ "stopReason": "max_tokens" }));
        assert_eq!(updates, [Update::Ended(Err("max_tokens".into()))]);
        assert!(!client.broken());
    }

    fn attached(files: &[(&str, &[u8])], takes: Value) -> (tempfile::TempDir, Client, Value) {
        let dir = tempfile::tempdir().unwrap();
        let base = files::real(dir.path()).unwrap();
        let file = |(name, content): &(&str, &[u8])| {
            let path = base.join(name);
            std::fs::write(&path, content).unwrap();
            let (name, bytes) = (name.to_string(), content.len() as u64);
            stardust_core::Attachment { name, path, bytes }
        };
        let files = files.iter().map(file).collect();
        let mut client = Client::new(None, None);
        client.attach(Prompt { text: "mira".into(), files });
        let capabilities = json!({ "promptCapabilities": takes });
        reply(&mut client, json!({ "protocolVersion": 1, "agentCapabilities": capabilities }));
        let (_, sent) = reply(&mut client, json!({ "sessionId": "s" }));
        let prompt = sent[0]["params"]["prompt"].clone();
        (dir, client, prompt)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n...";

    #[test]
    fn files_go_as_what_they_are_and_the_rest_as_paths() {
        let big = [PNG, &vec![0; MAX_INLINE as usize]].concat();
        let files: [(&str, &[u8]); 7] = [
            ("a.txt", PNG),
            ("b.png", b"no soy una imagen"),
            ("c.jpg", b"\xff\xd8\xff\xe0"),
            ("d", b"RIFF\0\0\0\0WEBPVP8 "),
            ("e f.pdf", b"%PDF-1.4"),
            ("g.png", &big),
            ("h.gif", b"GIF89a"),
        ];
        let takes = json!({ "image": true, "embeddedContext": true });
        let (dir, _, sent) = attached(&files, takes);
        let kinds: Vec<_> = sent.as_array().unwrap().iter().map(|b| &b["mimeType"]).collect();
        let (png, jpeg, webp) = ("image/png", "image/jpeg", "image/webp");
        assert_eq!(kinds, [&json!(null), &json!(png), &json!(jpeg), &json!(webp), &json!(null)]);
        assert_eq!(sent[1]["data"], BASE64_STANDARD.encode(PNG));
        assert_eq!(sent[4]["resource"]["mimeType"], PDF);
        assert_eq!(sent[4]["resource"]["blob"], BASE64_STANDARD.encode("%PDF-1.4"));
        let text = sent[0]["text"].as_str().unwrap();
        assert!(text.starts_with("mira\n\n"), "{text}");
        let base = files::real(dir.path()).unwrap();
        for (name, _) in files {
            let path = base.join(name).display().to_string();
            assert_eq!(text.contains(&path), ["b.png", "g.png", "h.gif"].contains(&name), "{name}");
        }
    }

    #[test]
    fn only_what_the_agent_declares_is_sent_to_it() {
        let files: [(&str, &[u8]); 2] = [("a.png", PNG), ("b.pdf", b"%PDF-1.4")];
        for (takes, inline, path) in [
            (json!({}), 0, "a.png b.pdf"),
            (json!({ "image": true }), 1, "b.pdf"),
            (json!({ "embeddedContext": true }), 1, "a.png"),
        ] {
            let (_dir, _, sent) = attached(&files, takes);
            assert_eq!(sent.as_array().unwrap().len(), 1 + inline);
            let text = sent[0]["text"].as_str().unwrap();
            for name in ["a.png", "b.pdf"] {
                assert_eq!(text.contains(name), path.contains(name), "{text}");
            }
        }
    }

    #[test]
    fn what_the_agent_does_not_accept_goes_again_as_a_path() {
        let takes = json!({ "image": true });
        let (_dir, mut client, _) = attached(&[("a.png", PNG)], takes);
        let invalid = json!({ "code": -32602, "message": "Invalid prompt" });
        let mut refuse = || {
            let updates = client.receive(&json!({ "id": client.calls, "error": invalid }));
            (updates, sent(&mut client))
        };
        let (updates, again) = refuse();
        assert_eq!(updates, []);
        let again = again[0]["params"]["prompt"].as_array().unwrap();
        assert_eq!(again.len(), 1);
        assert!(
            again[0]["text"]
                .as_str()
                .unwrap()
                .contains(&format!("{}a.png", std::path::MAIN_SEPARATOR))
        );
        let (updates, again) = refuse();
        assert_eq!(updates, [Update::Ended(Err("Invalid prompt".into()))]);
        assert!(again.is_empty() && !client.broken());
    }

    #[cfg(unix)]
    #[test]
    fn only_a_plain_file_that_stays_in_place_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let base = files::real(dir.path()).unwrap();
        let (real, link, pipe) = (base.join("a"), base.join("b"), base.join("c"));
        std::fs::write(&real, PNG).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::os::unix::fs::symlink(&base, base.join("d")).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        assert_eq!(content(&real, 100).as_deref(), Some(PNG));
        assert_eq!(content(&real, 5), None);
        for path in [link, pipe, base.join("d/a"), base.join("nada"), base] {
            assert_eq!(content(&path, 100), None, "{}", path.display());
        }
    }

    #[test]
    fn a_failed_start_is_final() {
        for (answers, error) in [
            (vec![], json!({ "error": { "code": -32000, "message": "Authentication required" } })),
            (vec![json!({ "protocolVersion": 1 })], json!({ "error": { "message": "x" } })),
            (vec![], json!({ "result": { "protocolVersion": 2 } })),
        ] {
            let mut client = Client::new(None, None);
            client.prompt("uno");
            for answer in answers {
                reply(&mut client, answer);
            }
            client.output();
            let mut error = error;
            error["id"] = client.calls.into();
            assert!(matches!(client.receive(&error)[..], [Update::Ended(Err(_))]));
            assert!(client.broken() && !client.busy() && !client.working());
            assert_eq!(client.output(), "");
        }
    }

    #[test]
    fn requests_from_the_agent_are_always_answered() {
        let mut client = talking();
        let ask = |tool: &str| {
            json!({ "id": "7", "method": "session/request_permission", "params": {
                "toolCall": { "toolCallId": tool },
                "options": [{ "optionId": "no", "kind": "reject_once" },
                    { "optionId": "si", "kind": "allow_once" }] } })
        };
        client.output();
        client.receive(&ask("t"));
        client.receive(&ask("interaction_1"));
        client.receive(&json!({ "id": 8, "method": "fs/read_text_file", "params": {} }));
        let answers = sent(&mut client);
        assert_eq!(answers[0]["id"], "7");
        let chosen = json!({ "outcome": "selected", "optionId": "si" });
        assert_eq!(answers[0]["result"]["outcome"], chosen);
        assert_eq!(answers[1]["result"]["outcome"], json!({ "outcome": "cancelled" }));
        assert_eq!(answers[2]["error"]["code"], -32601);
        assert!(client.busy());
    }

    #[test]
    fn what_the_types_do_not_know_is_ignored() {
        let mut client = Client::new(None, None);
        client.prompt("uno");
        client.output();
        let (updates, next) = reply(
            &mut client,
            json!({ "protocolVersion": 1, "propio": {}, "authMethods": [{ "type": "nuevo" }, 7],
                "agentInfo": "x", "agentCapabilities": { "loadSession": true,
                    "load_session": true, "mcpCapabilities": 3, "auth": { "otro": [] } } }),
        );
        assert_eq!((updates, &next[0]["method"]), (vec![], &json!("session/new")));
        let (updates, _) = reply(
            &mut client,
            json!({ "sessionId": "s", "session_id": "s", "modes": 1, "configOptions": [{}],
                "models": { "currentModelId": "m", "availableModels": 1 } }),
        );
        assert_eq!(updates, [Update::Started("s".into()), Update::Model("m".into())]);

        for unknown in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "sessionUpdate": "algo_nuevo", "x": 1 }),
            json!({ "sessionUpdate": 3 }),
            json!({ "sessionUpdate": "plan", "entries": "x" }),
            json!({ "sessionUpdate": "usage_update" }),
            json!({ "sessionUpdate": "available_commands_update" }),
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": "x" }),
            json!({ "sessionUpdate": "usage_update", "used": 1, "size": 2, "_meta": { "x": 1 } }),
            json!({ "sessionUpdate": "tool_call", "title": "sin id" }),
            json!({ "sessionUpdate": "tool_call_update", "status": "completed" }),
            json!({ "sessionUpdate": "agent_message_chunk" }),
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "holograma" } }),
        ] {
            assert_eq!(update(&mut client, unknown.clone()), [], "{unknown}");
        }
        assert_eq!(client.receive(&json!({ "method": "session/update" })), []);
        assert_eq!(client.receive(&json!({ "method": "_propio/aviso", "params": 1 })), []);
        assert_eq!(client.receive(&json!([1])), []);
        assert!(client.busy() && !client.broken() && client.output().is_empty());

        let (updates, _) = reply(&mut client, json!({ "stopReason": "motivo_nuevo", "x": 1 }));
        assert_eq!(updates, [Update::Ended(Err("motivo_nuevo".into()))]);
        assert!(!client.broken());
    }

    #[test]
    fn the_commands_it_offers_survive_unknown_details() {
        let mut client = talking();
        let mut offer = |commands: Value| {
            let kind = "available_commands_update";
            update(&mut client, json!({ "sessionUpdate": kind, "availableCommands": commands }))
        };
        let commands = json!([{ "name": "compact", "description": "Resume", "input": 3 }, 7,
            { "description": "sin nombre" }, { "name": "init", "description": null }]);
        let known = vec![("compact".into(), Some("Resume".into())), ("init".into(), None)];
        assert_eq!(offer(commands), [Update::Commands(known)]);
        assert_eq!(offer(json!([])), [Update::Commands(vec![])]);
    }

    #[test]
    fn a_tool_call_survives_unknown_details() {
        let mut client = talking();
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "tool_call_id": "t",
            "name": "leer", "args": {}, "kind": "nuevo", "status": "nuevo",
            "content": [{ "type": "nuevo" }], "locations": 4, "rawInput": { "b": 1, "a": 2 } });
        let input = json!({ "b": 1, "a": 2 });
        let started = Update::Tool { id: "t".into(), name: "leer".into(), input };
        assert_eq!(update(&mut client, call), [started]);
        let progress = |status: &str| {
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": status,
                "title": 5, "content": "x", "rawOutput": { "output": "fin", "exit_code": 1 } })
        };
        assert_eq!(update(&mut client, progress("pausado")), []);
        let ended = Update::ToolEnded { id: "t".into(), output: "fin".into(), failed: true };
        assert_eq!(update(&mut client, progress("failed")), [ended]);
    }

    #[test]
    fn a_subagent_that_does_not_start_fails_at_once() {
        let mut client = talking();
        let call = |kind: &str, id: &str, status: &str| json!({ "sessionUpdate": kind, "toolCallId": id, "name": SUBAGENT, "status": status });
        for (id, status) in [("a", "failed"), ("b", "completed")] {
            update(&mut client, call("tool_call", id, "in_progress"));
            let ended = update(&mut client, call("tool_call_update", id, status));
            assert_eq!(ended.len(), usize::from(status == "failed"));
        }
        let (updates, _) = reply(&mut client, json!({ "stopReason": "cancelled" }));
        assert_eq!(updates, [Update::Ended(Err("cancelled".into()))]);
        assert!(client.subagents.is_empty());
    }

    #[test]
    fn a_permission_survives_unknown_options() {
        let mut client = talking();
        client.output();
        let ask = |options: Value| {
            json!({ "id": 1, "method": "session/request_permission",
                "params": { "toolCall": { "kind": "nuevo" }, "options": options } })
        };
        client.receive(&ask(json!([{ "optionId": "x", "kind": "allow_nuevo" }, 3,
            { "optionId": "si", "kind": "allow_once", "propio": 1 }])));
        client.receive(&ask(json!([{ "optionId": "x", "kind": "allow_nuevo" }])));
        client.receive(&ask(json!(null)));
        let answers = sent(&mut client);
        let chosen = json!({ "outcome": "selected", "optionId": "si" });
        assert_eq!(answers[0]["result"]["outcome"], chosen);
        for answer in &answers[1..] {
            assert_eq!(answer["result"]["outcome"], json!({ "outcome": "cancelled" }));
        }
        assert_eq!(answers.len(), 3);
    }

    #[test]
    fn a_failed_compaction_is_an_error() {
        let mut client = talking();
        let mut compact = |status: &str| {
            let state = json!({ "status": status, "error": { "message": "sin resumen" } });
            let meta = json!({ "opencode/compaction": state });
            update(&mut client, json!({ "sessionUpdate": "session_info_update", "_meta": meta }));
            let updates = reply(&mut client, json!({ "stopReason": "end_turn" })).0;
            client.prompt("otra");
            updates
        };
        assert_eq!(compact("failed"), [Update::Ended(Err("sin resumen".into()))]);
        assert_eq!(compact("completed"), [Update::Ended(Ok(String::new()))]);
    }

    #[test]
    fn ask_mode_forwards_permissions_and_fails_closed_on_unknown_or_cancel() {
        let mut client = Client::new(None, None);
        client.prompt("uno");
        reply(&mut client, json!({ "protocolVersion": 1 }));
        reply(&mut client, json!({ "sessionId": "s" }));
        client.output();

        let ask = |id: &str, name: &str| {
            json!({
                "id": id,
                "method": "session/request_permission",
                "params": {
                    "toolCall": {
                        "toolCallId": "tc1",
                        "name": name,
                        "rawInput": { "command": "cargo test" }
                    },
                    "options": [
                        { "optionId": "deny_one", "kind": "reject_once" },
                        { "optionId": "allow_one", "kind": "allow_once" },
                        { "optionId": "allow_all", "kind": "allow_always" }
                    ]
                }
            })
        };

        let updates = client.receive(&ask("req-1", "run_command"));
        assert_eq!(
            updates,
            [Update::PermissionRequest {
                id: "acp-perm-1".into(),
                tool: "run_command".into(),
                detail: "cargo test".into(),
                allow_session: true,
            }]
        );
        assert!(sent(&mut client).is_empty());
        assert!(client.busy());

        assert!(client.decide_permission("acp-perm-1", PermissionDecision::AllowSession));
        assert!(!client.decide_permission("acp-perm-1", PermissionDecision::AllowOnce));
        let answers = sent(&mut client);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["id"], "req-1");
        assert_eq!(
            answers[0]["result"]["outcome"],
            json!({ "outcome": "selected", "optionId": "allow_all" })
        );

        let updates = client.receive(&ask("req-2", "write_file"));
        assert_eq!(updates.len(), 1);
        client.deny_all_pending();
        let answers = sent(&mut client);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["id"], "req-2");
        assert_eq!(
            answers[0]["result"]["outcome"],
            json!({ "outcome": "selected", "optionId": "deny_one" })
        );

        let bad = json!({
            "id": "req-3",
            "method": "session/request_permission",
            "params": { "toolCall": { "toolCallId": "tc2" }, "options": [] }
        });
        assert!(client.receive(&bad).is_empty());
        let answers = sent(&mut client);
        assert_eq!(answers[0]["result"]["outcome"], json!({ "outcome": "cancelled" }));
    }

    #[test]
    fn an_error_without_a_code_keeps_its_message() {
        let mut client = talking();
        let error = json!({ "message": "sin cuota", "data": "detalle" });
        let updates = client.receive(&json!({ "id": client.calls, "error": error }));
        assert_eq!(updates, [Update::Ended(Err("sin cuota: detalle".into()))]);
        assert!(!client.broken());
    }
}
