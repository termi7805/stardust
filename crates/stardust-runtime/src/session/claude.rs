//! Sesiones de Claude Code: un proceso que recibe los mensajes por la entrada.

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::Engine;

use super::{MAX_ERROR, Provider, SessionEvent};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

#[derive(Default)]
pub struct Claude {
    interrupts: u32,
}

impl Provider for Claude {
    fn kept(&self) -> &'static [&'static str] {
        &[]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(&self, tools: &Tools, engine: &Engine, _resume: Option<&str>) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, "")?;
        launch
            .args
            .extend(["--input-format=stream-json", "--include-partial-messages"].map(Into::into));
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        });
        format!("{message}\n")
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
        parse(event)
    }

    fn lost(&self, _error: &str) -> bool {
        false
    }
}

fn parse(event: &Value) -> Vec<SessionEvent> {
    let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
    let blocks = || event["message"]["content"].as_array().into_iter().flatten();
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            vec![SessionEvent::Model(string(&event["model"], 100))]
        }
        Some("stream_event") => match event["event"]["delta"]["text"].as_str() {
            Some(text) => vec![SessionEvent::Text(text::reveal(text))],
            // Separa los párrafos de antes y después de usar una herramienta.
            None if event["event"]["content_block"]["type"] == "text" => {
                vec![SessionEvent::Text("\n\n".into())]
            }
            None => vec![],
        },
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
            .collect(),
        Some("result") => {
            let failed = event["is_error"] == true || event["subtype"] != "success";
            let reason = event["result"].as_str().or(event["subtype"].as_str());
            let error =
                failed.then(|| text::truncate(text::clean(reason.unwrap_or("?")), MAX_ERROR));
            let cost_usd = event["total_cost_usd"].as_f64().filter(|c| c.is_finite());
            vec![SessionEvent::TurnEnded { cost_usd: cost_usd.unwrap_or(0.).max(0.), error }]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let error = Some("You've hit your limit".to_owned());
        assert_eq!(parse(&limit), [SessionEvent::TurnEnded { cost_usd: 0.5, error }]);
    }
}
