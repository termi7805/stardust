use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use stardust_core::{Backend, watch::Moment};
use stardust_system::lineage;

use super::{Run, Told, origin, text};

const MAX_META_BYTES: u64 = 256 * 1024;
const GROUPED: &str = "collaboration";

#[derive(Deserialize)]
struct Said {
    session_id: String,
    hook_event_name: String,
    cwd: PathBuf,
    model: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    tool_name: Option<String>,
    status: Option<String>,
    error: Option<String>,
    prompt: Option<String>,
    last_assistant_message: Option<String>,
}

#[derive(Deserialize)]
struct Written {
    transcript_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct First {
    payload: Meta,
}

#[derive(Deserialize)]
struct Meta {
    source: String,
}

pub fn told(input: &[u8], texts: bool) -> Option<Told> {
    let said: Said = serde_json::from_slice(input).ok()?;
    Some(Told {
        session: said.session_id.clone(),
        folder: said.cwd.clone(),
        model: said.model.clone().filter(|_| said.agent_id.is_none()),
        name: None,
        moment: moment(said, texts)?,
    })
}

pub fn run(input: &[u8]) -> Option<Run> {
    let line = origin::line(lineage::parent())?;
    let own = line.first()?;
    let has = |wanted: &str| {
        let mut args = own.args.iter().flatten().skip(1);
        args.any(|arg| arg.split('=').next() == Some(wanted))
    };
    let headless = match own.args {
        Some(_) => origin::prints(own, Backend::Codex),
        None => serde_json::from_slice::<Written>(input)
            .is_ok_and(|said| said.transcript_path.is_some_and(|path| executes(&path))),
    };
    let service = has("app-server") && has("--listen");
    Some(Run { line, headless: headless && !service, service })
}

fn executes(transcript: &Path) -> bool {
    let first = || {
        let mut line = String::new();
        let file = fs::File::open(transcript).ok()?;
        BufReader::new(file.take(MAX_META_BYTES)).read_line(&mut line).ok()?;
        serde_json::from_str::<First>(&line).ok()
    };
    first().is_some_and(|first| first.payload.source == "exec")
}

fn moment(said: Said, texts: bool) -> Option<Moment> {
    let main = said.agent_id.is_none();
    let (id, kind) = (said.agent_id, said.agent_type.unwrap_or_default());
    Some(match said.hook_event_name.as_str() {
        "SessionStart" => Moment::Started,
        "UserPromptSubmit" if main => Moment::Asked { text: text(said.prompt, texts) },
        "PreToolUse" => {
            let name = said.tool_name?;
            let bare = name.strip_prefix(GROUPED).filter(|bare| !bare.is_empty());
            Moment::Tool { name: bare.unwrap_or(&name).to_owned() }
        }
        "SubagentStart" => Moment::SubagentStarted { id: id?, kind },
        "SubagentStop" => Moment::SubagentEnded { id: id?, kind },
        "PermissionRequest" => Moment::Waits,
        "PostModelRequest" if main => match said.status?.as_str() {
            "completed" => Moment::Resumed,
            "failed" => {
                Moment::Failed { error: reason(&said.error.unwrap_or_default()).to_owned() }
            }
            _ => return None,
        },
        "Stop" => Moment::Answered { text: text(said.last_assistant_message, texts), busy: false },
        "Interrupt" => Moment::Interrupted,
        "SessionEnd" => Moment::Ended,
        _ => return None,
    })
}

fn reason(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    let says = |all: &[&str]| all.iter().any(|one| error.contains(one));
    match () {
        () if says(&["usage limit", "rate limit", "status 429"]) => "rate_limit",
        () if says(&["quota", "billing", "credits"]) => "billing_error",
        () if says(&["status 401", "sign in", "log in", "logged out"]) => "authentication_failed",
        () if says(&["high demand", "status 5", "overloaded", "at capacity"]) => "server_error",
        () => "request_failed",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn heard(event: &str, more: Value, texts: bool) -> Option<Told> {
        let mut said = json!({
            "session_id": "s", "hook_event_name": event, "cwd": "/r", "model": "gpt-6-sol",
            "transcript_path": null, "turn_id": "t", "prompt": "SECRETO",
            "last_assistant_message": "SECRETO", "tool_name": "Bash",
            "tool_input": { "command": "SECRETO" }, "tool_response": "SECRETO",
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        told(&serde_json::to_vec(&said).unwrap(), texts)
    }

    fn says(event: &str, more: Value) -> Option<Moment> {
        heard(event, more, false).map(|told| told.moment)
    }

    #[test]
    fn texts_are_left_out_unless_the_person_wants_them() {
        for event in ["SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "Stop"]
        {
            let told = says(event, json!({})).unwrap();
            assert!(!serde_json::to_string(&told).unwrap().contains("SECRETO"), "{event}");
        }
        let asked = heard("UserPromptSubmit", json!({}), true).unwrap();
        assert_eq!(asked.moment, Moment::Asked { text: Some("SECRETO".into()) });
        assert_eq!(asked.model.as_deref(), Some("gpt-6-sol"));
    }

    #[test]
    fn a_failure_is_told_without_its_words() {
        let failed =
            |error: &str| says("PostModelRequest", json!({ "status": "failed", "error": error }));
        let cases = [
            ("You’ve hit your usage limit. Try again at 7:58 PM.", "rate_limit"),
            (
                "unexpected status 401 Unauthorized: bad key, url: http://h/v1",
                "authentication_failed",
            ),
            ("We’re currently experiencing high demand, which may cause errors.", "server_error"),
            ("{\"error\": \"SECRETO\"}", "request_failed"),
            ("", "request_failed"),
        ];
        for (error, known) in cases {
            assert_eq!(failed(error), Some(Moment::Failed { error: known.into() }), "{error}");
        }
    }

    #[test]
    fn only_the_requests_of_the_run_itself_count() {
        let status = |status: &str| says("PostModelRequest", json!({ "status": status }));
        assert_eq!(status("completed"), Some(Moment::Resumed));
        assert_eq!(status("cancelled"), None, "ya lo dice Interrupt");
        let inside = json!({ "status": "failed", "error": "x", "agent_id": "a" });
        assert_eq!(says("PostModelRequest", inside), None);
        let start = json!({ "agent_id": "a", "agent_type": "explorer" });
        let (id, kind) = ("a".to_owned(), "explorer".to_owned());
        assert_eq!(says("SubagentStart", start), Some(Moment::SubagentStarted { id, kind }));
        let spawn = says("PreToolUse", json!({ "tool_name": "collaborationspawn_agent" }));
        assert_eq!(spawn, Some(Moment::Tool { name: "spawn_agent".into() }));
    }

    #[test]
    fn without_arguments_the_transcript_says_if_nobody_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        for (source, expected) in [(json!("exec"), true), (json!("cli"), false)] {
            let meta = json!({ "type": "session_meta", "payload": { "source": source } });
            fs::write(&path, format!("{meta}\n{{}}\n")).unwrap();
            assert_eq!(executes(&path), expected);
        }
        assert!(!executes(&dir.path().join("none")));
    }
}
