use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;
use stardust_core::{Backend, watch::Moment};
use stardust_system::lineage::{self, Ancestor};

use super::{Run, Told, origin, text};

const ASKS: &str = "ask_question";
const LAUNCHES: &str = "invoke_subagent";
const SHARED: &str = "server";
const ID_LEN: usize = 36;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    conversation_id: String,
    root_conversation_id: Option<String>,
    hook_event_name: String,
    cwd: PathBuf,
    model_name: Option<String>,
    last_user_input: Option<String>,
    invocation_num: Option<u32>,
    tool_call: Option<Call>,
    result: Option<String>,
    termination_reason: Option<String>,
    error: Option<String>,
    fully_idle: Option<bool>,
}

#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default)]
    args: Value,
}

pub fn told(input: &[u8], texts: bool, headless: bool) -> Option<Told> {
    let said: Said = serde_json::from_slice(input).ok()?;
    let root = said.root_conversation_id.clone().filter(|root| !root.is_empty());
    let session = root.unwrap_or_else(|| said.conversation_id.clone());
    let main = session == said.conversation_id;
    Some(Told {
        session,
        folder: said.cwd.clone(),
        model: said.model_name.clone().filter(|_| main),
        name: None,
        moment: moment(said, main, texts, headless)?,
    })
}

pub fn run() -> Option<Run> {
    let given = std::env::args().nth(3).and_then(|pid| pid.parse().ok());
    let line = origin::line(given.unwrap_or_else(lineage::parent))?;
    let own = &line[0];
    if !origin::named(own, Backend::Antigravity) || shared(own) {
        return None;
    }
    let headless = origin::prints(own, Backend::Antigravity);
    Some(Run { line, headless, service: false })
}

fn shared(own: &Ancestor) -> bool {
    let mut args = own.args.iter().flatten().skip(1);
    args.find(|arg| !arg.starts_with('-')).is_some_and(|first| first == SHARED)
}

fn moment(said: Said, main: bool, texts: bool, headless: bool) -> Option<Moment> {
    let id = said.conversation_id;
    let idle = said.fully_idle.unwrap_or(true);
    let call = said.tool_call;
    Some(match said.hook_event_name.as_str() {
        "PreInvocation" if said.invocation_num.unwrap_or(0) > 0 => return None,
        "PreInvocation" if main => Moment::Asked { text: text(said.last_user_input, texts) },
        "PreInvocation" => Moment::SubagentStarted { id, kind: String::new() },
        "PreToolUse" => match call?.name {
            name if name != ASKS => Moment::Tool { name },
            _ if main && !headless => Moment::Waits,
            _ => return None,
        },
        "PostToolUse" => match call? {
            call if call.name == ASKS => Moment::Tool { name: call.name },
            call if call.name == LAUNCHES => Moment::SubagentStarted {
                id: launched(&said.result?)?,
                kind: call.args.get("TypeName")?.as_str()?.to_owned(),
            },
            _ => return None,
        },
        "Stop" if !main => {
            return idle.then_some(Moment::SubagentEnded { id, kind: String::new() });
        }
        "Stop" => match said.termination_reason.as_deref().unwrap_or_default() {
            "ERROR" => Moment::Failed { error: reason(&said.error.unwrap_or_default()) },
            limit @ ("MAX_INVOCATIONS" | "MAX_FORCED_INVOCATIONS") => {
                Moment::Failed { error: limit.to_ascii_lowercase() }
            }
            "USER_CANCELED" => Moment::Interrupted,
            _ => Moment::Answered { text: None, busy: !idle },
        },
        _ => return None,
    })
}

fn launched(result: &str) -> Option<String> {
    let after = result.split_once("\"conversationId\"")?.1;
    let id = after.trim_start_matches([':', ' ']).strip_prefix('"')?.split_once('"')?.0;
    let plain = id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    (id.len() == ID_LEN && plain).then(|| id.to_owned())
}

fn reason(error: &str) -> String {
    let after = error.split_once("Status: ").map_or("", |(_, after)| after);
    let status = after.split(|c: char| !c.is_ascii_uppercase() && c != '_').next();
    let known = match status.unwrap_or_default() {
        "RESOURCE_EXHAUSTED" => "rate_limit",
        "UNAUTHENTICATED" | "PERMISSION_DENIED" => "authentication_failed",
        "INTERNAL" | "UNAVAILABLE" | "DEADLINE_EXCEEDED" => "server_error",
        other => return other.to_ascii_lowercase(),
    };
    known.to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use stardust_core::watch::Process;

    use super::*;

    const ROOT: &str = "ac07b8cd-4c1e-4492-b426-e16c52b4082a";
    const INNER: &str = "a15f3353-41fd-4c0e-8305-29f51dbef2bc";

    fn hear(from: &str, event: &str, more: Value, texts: bool, headless: bool) -> Option<Told> {
        let mut said = json!({
            "conversationId": from, "rootConversationId": ROOT, "hookEventName": event,
            "cwd": "/work", "workspacePaths": ["/work"], "modelName": "gemini-4-neon-high",
            "lastUserInput": "SECRETO", "transcriptPath": "/t", "artifactDirectoryPath": "/a",
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        told(&serde_json::to_vec(&said).unwrap(), texts, headless)
    }

    fn at(from: &str, event: &str, more: Value) -> Option<Moment> {
        hear(from, event, more, false, true).map(|told| told.moment)
    }

    fn stop(reason: &str, error: &str, idle: bool) -> Value {
        json!({ "executionNum": 0, "terminationReason": reason, "error": error,
            "fullyIdle": idle, "continuationActive": false })
    }

    fn tool(name: &str, args: Value, result: &str) -> Value {
        json!({ "stepIdx": 2, "toolCall": { "id": "x", "name": name, "args": args },
            "result": result, "error": "" })
    }

    #[test]
    fn a_turn_starts_with_its_first_call_to_the_model() {
        let first = json!({ "invocationNum": 0, "initialNumSteps": 1 });
        let told = hear(ROOT, "PreInvocation", first.clone(), false, true).unwrap();
        assert_eq!((told.session.as_str(), told.moment), (ROOT, Moment::Asked { text: None }));
        assert_eq!(told.model.as_deref(), Some("gemini-4-neon-high"));
        let told = hear(ROOT, "PreInvocation", first, true, true).unwrap();
        assert_eq!(told.moment, Moment::Asked { text: Some("SECRETO".into()) });
        assert_eq!(at(ROOT, "PreInvocation", json!({ "invocationNum": 3 })), None);
        assert_eq!(at(ROOT, "PostInvocation", json!({ "invocationNum": 0 })), None);
    }

    #[test]
    fn only_the_name_of_a_tool_is_told() {
        let run = tool("run_command", json!({ "CommandLine": "SECRETO" }), "SECRETO");
        for texts in [false, true] {
            let told = hear(ROOT, "PreToolUse", run.clone(), texts, true).unwrap();
            assert_eq!(told.moment, Moment::Tool { name: "run_command".into() });
        }
        assert_eq!(at(ROOT, "PostToolUse", run), None);
        let odd = tool("mcp", json!([1, "SECRETO"]), "");
        assert_eq!(at(ROOT, "PreToolUse", odd), Some(Moment::Tool { name: "mcp".into() }));
        assert_eq!(at(ROOT, "PreToolUse", json!({})), None);
    }

    #[test]
    fn a_question_waits_for_the_person_only_in_a_terminal() {
        let asks = tool("ask_question", json!({ "questions": ["SECRETO"] }), "SECRETO");
        let told = |event, headless| {
            hear(ROOT, event, asks.clone(), false, headless).map(|told| told.moment)
        };
        assert_eq!(told("PreToolUse", false), Some(Moment::Waits));
        assert_eq!(told("PreToolUse", true), None);
        let answered = Moment::Tool { name: "ask_question".into() };
        assert_eq!(told("PostToolUse", false), Some(answered));
    }

    #[test]
    fn a_subagent_is_a_conversation_inside_another() {
        let first = json!({ "invocationNum": 0 });
        let told = hear(INNER, "PreInvocation", first, true, true).unwrap();
        assert_eq!((told.session.as_str(), told.model), (ROOT, None));
        let started = |kind: &str| Moment::SubagentStarted { id: INNER.into(), kind: kind.into() };
        assert_eq!(told.moment, started(""));
        let args = json!({ "TypeName": "reviewer", "Role": "SECRETO", "Prompt": "SECRETO" });
        let made = format!(
            "Created the following subagent:\n{{\n  \"conversationId\":  \"{INNER}\",\n  \
             \"logAbsoluteUri\":  \"file:///h\"\n}}"
        );
        let launch = |result: &str| tool("invoke_subagent", args.clone(), result);
        assert_eq!(at(ROOT, "PostToolUse", launch(&made)), Some(started("reviewer")));
        for bad in ["", "SECRETO", "\"conversationId\": \"SECRETO\"", "\"conversationId\""] {
            assert_eq!(at(ROOT, "PostToolUse", launch(bad)), None, "{bad}");
        }
        let ended = Moment::SubagentEnded { id: INNER.into(), kind: String::new() };
        assert_eq!(at(INNER, "Stop", stop("NO_TOOL_CALL", "", true)), Some(ended.clone()));
        assert_eq!(at(INNER, "Stop", stop("ERROR", "SECRETO", true)), Some(ended));
        assert_eq!(at(INNER, "Stop", stop("NO_TOOL_CALL", "", false)), None);
    }

    #[test]
    fn a_stop_says_how_the_turn_ended() {
        let ends =
            |reason: &str, error: &str, idle| at(ROOT, "Stop", stop(reason, error, idle)).unwrap();
        let answered = |busy| Moment::Answered { text: None, busy };
        assert_eq!(ends("NO_TOOL_CALL", "", true), answered(false));
        assert_eq!(ends("NO_TOOL_CALL", "", false), answered(true));
        let failed = |error: &str| Moment::Failed { error: error.into() };
        let says = |status: &str| {
            format!("generating: Error 400, Message: SECRETO, Status: {status}, Details: [SECRETO]")
        };
        for (status, error) in [
            ("RESOURCE_EXHAUSTED", "rate_limit"),
            ("UNAUTHENTICATED", "authentication_failed"),
            ("INTERNAL", "server_error"),
            ("INVALID_ARGUMENT", "invalid_argument"),
            ("", ""),
        ] {
            assert_eq!(ends("ERROR", &says(status), true), failed(error));
        }
        assert_eq!(ends("ERROR", "SECRETO", true), failed(""));
        assert_eq!(ends("MAX_INVOCATIONS", "", true), failed("max_invocations"));
        assert_eq!(ends("USER_CANCELED", "", true), Moment::Interrupted);
    }

    #[test]
    fn the_shared_server_is_told_apart() {
        let own = |args: &[&str]| Ancestor {
            process: Process { pid: 1, born: "1".into() },
            parent: 0,
            name: "agy".into(),
            args: Some(args.iter().map(|arg| (*arg).to_owned()).collect()),
        };
        assert!(shared(&own(&["agy", "server", "run"])));
        assert!(shared(&own(&["agy", "--sandbox", "server"])));
        assert!(!shared(&own(&["agy", "--server"])));
        assert!(!shared(&own(&["agy", "-p", "restart the server"])));
        assert!(!shared(&own(&["agy"])));
    }
}
