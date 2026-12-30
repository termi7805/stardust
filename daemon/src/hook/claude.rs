use std::{env, path::PathBuf};

use serde::{Deserialize, de::IgnoredAny};
use stardust_core::watch::Moment;
use stardust_system::lineage;

use super::{Run, Told, origin, text};

#[derive(Deserialize)]
struct Said {
    session_id: String,
    hook_event_name: String,
    cwd: PathBuf,
    model: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    tool_name: Option<String>,
    error: Option<String>,
    background_tasks: Option<Vec<IgnoredAny>>,
    prompt: Option<String>,
    last_assistant_message: Option<String>,
}

pub fn told(input: &[u8], texts: bool) -> Option<Told> {
    let said: Said = serde_json::from_slice(input).ok()?;
    let main = said.agent_id.is_none();
    Some(Told {
        session: said.session_id.clone(),
        folder: said.cwd.clone(),
        model: said.model.clone().filter(|_| main),
        name: said.agent_type.clone().filter(|_| main),
        moment: moment(said, texts)?,
    })
}

pub fn run() -> Option<Run> {
    let own = env::var("CLAUDE_PID").ok().and_then(|pid| pid.parse().ok());
    let line = origin::line(own.unwrap_or_else(lineage::parent))?;
    let entry = env::var("CLAUDE_CODE_ENTRYPOINT").unwrap_or_default();
    Some(Run { line, headless: entry.starts_with("sdk"), service: false })
}

fn moment(said: Said, texts: bool) -> Option<Moment> {
    let (id, kind) = (said.agent_id, said.agent_type.unwrap_or_default());
    Some(match said.hook_event_name.as_str() {
        "SessionStart" => Moment::Started,
        "UserPromptSubmit" => Moment::Asked { text: text(said.prompt, texts) },
        "PreToolUse" => Moment::Tool { name: said.tool_name? },
        "SubagentStart" => Moment::SubagentStarted { id: id?, kind },
        "SubagentStop" => Moment::SubagentEnded { id: id?, kind },
        "Notification" => Moment::Waits,
        "Stop" => Moment::Answered {
            text: text(said.last_assistant_message, texts),
            busy: said.background_tasks.is_some_and(|tasks| !tasks.is_empty()),
        },
        "StopFailure" => Moment::Failed { error: said.error.unwrap_or_default() },
        "SessionEnd" => Moment::Ended,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn said(event: &str, more: Value) -> Said {
        let mut said = json!({
            "session_id": "s", "hook_event_name": event, "cwd": "/r", "transcript_path": "/t",
            "prompt": "SECRETO", "last_assistant_message": "SECRETO",
            "tool_input": { "command": "SECRETO" }, "message": "SECRETO",
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(said).unwrap()
    }

    #[test]
    fn texts_are_left_out_unless_the_person_wants_them() {
        for event in ["SessionStart", "UserPromptSubmit", "Notification", "Stop", "SessionEnd"] {
            let told = moment(said(event, json!({})), false).unwrap();
            assert!(!serde_json::to_string(&told).unwrap().contains("SECRETO"), "{event}");
        }
        let tool = json!({ "tool_name": "Bash" });
        for texts in [false, true] {
            let told = moment(said("PreToolUse", tool.clone()), texts).unwrap();
            assert_eq!(told, Moment::Tool { name: "Bash".into() });
            let error = json!({ "error": "rate_limit", "error_details": "SECRETO" });
            let told = moment(said("StopFailure", error), texts).unwrap();
            assert_eq!(told, Moment::Failed { error: "rate_limit".into() });
        }
        let told = moment(said("UserPromptSubmit", json!({})), true).unwrap();
        assert_eq!(told, Moment::Asked { text: Some("SECRETO".into()) });
        assert_eq!(moment(said("Otro", json!({})), true), None);
    }

    #[test]
    fn an_answer_with_work_behind_is_not_the_end() {
        let busy = |tasks: Value| match moment(
            said("Stop", json!({ "background_tasks": tasks })),
            false,
        ) {
            Some(Moment::Answered { busy, .. }) => busy,
            other => panic!("{other:?}"),
        };
        assert!(busy(json!([{ "id": "a", "type": "subagent" }])));
        assert!(!busy(json!([])) && !busy(Value::Null));
    }
}
