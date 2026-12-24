//! Claude Code en modo no interactivo.

use std::{path::Path, time::SystemTime};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{Launch, Parser, Progress, read_session, sum};
use crate::text;

const EXPIRED: &str =
    "la sesión de Claude ha caducado. Para renovarla, ábrelo en una terminal: `claude`";

/// El sandbox es la barrera, así que Claude no pregunta. Sin MCP: ni los del repositorio ni los
/// conectores de la cuenta, que darían acceso a datos del usuario ajenos a la tarea.
pub fn launch(session: &Path, home: &Path, model: Option<&str>, prompt: &str) -> Result<Launch> {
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
    args.push(format!("--append-system-prompt={}", super::PLACE));
    args.extend(model.map(|m| format!("--model={m}")));
    Ok(Launch {
        args,
        input: prompt.into(),
        session: (".claude/.credentials.json", credentials(session)?),
        env: vec![
            ("CLAUDE_CONFIG_DIR", home.join(".claude").into()),
            ("ENABLE_CLAUDEAI_MCP_SERVERS", "false".into()),
            ("DISABLE_AUTOUPDATER", "1".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ],
        long_lived_key: false,
    })
}

/// Quita los tokens de MCP, ajenos a la tarea, y el de renovación: si el sandbox lo gastara, no
/// podría guardar el nuevo y cerraría la sesión del usuario.
fn credentials(source: &Path) -> Result<Vec<u8>> {
    let mut all = read_session(
        source,
        "falta iniciar sesión en Claude Code. Ábrelo en una terminal: `claude`",
    )?;
    let mut oauth = all["claudeAiOauth"].take();
    ensure!(
        oauth["accessToken"].is_string(),
        "falta iniciar sesión en Claude Code con tu suscripción. Ábrelo en una terminal: `claude`"
    );
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis() as u64;
    ensure!(oauth["expiresAt"].as_u64().is_none_or(|at| at > now + 60_000), EXPIRED);
    let fields = oauth.as_object_mut().context("sesión de Claude no válida")?;
    fields.retain(|key, _| !key.starts_with("refreshToken"));
    Ok(json!({ "claudeAiOauth": oauth }).to_string().into_bytes())
}

/// Sin las lecturas de caché, que repiten el contexto en cada turno e inflarían el total.
fn tokens(usage: &Value) -> u64 {
    sum(usage, &["input_tokens", "output_tokens", "cache_creation_input_tokens"])
}

/// `content` es un texto o una lista de bloques.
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
    /// Tokens de los mensajes terminados y del que está en curso.
    done: u64,
    current: (String, u64),
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => progress.model(&event["model"]),
            Some("assistant") => self.assistant(&event["message"], progress),
            Some("user") => {
                for block in event["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        let id = block["tool_use_id"].as_str().unwrap_or_default();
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
    fn assistant(&mut self, message: &Value, progress: &mut Progress) {
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => progress.say(block["text"].as_str().unwrap_or_default()),
                Some("tool_use") => progress.start(
                    block["id"].as_str().unwrap_or_default(),
                    block["name"].as_str().unwrap_or("?"),
                    &block["input"],
                ),
                _ => {}
            }
        }
        // Cada bloque de un mismo mensaje repite su `usage`.
        let count = tokens(&message["usage"]);
        if count > 0 {
            let id = text::one_line(message["id"].as_str().unwrap_or_default(), 100);
            if self.current.0 != id {
                self.done = self.done.saturating_add(self.current.1);
            }
            self.current = (id, count);
            progress.usage(self.done.saturating_add(count), 0.);
        }
    }

    fn result(&mut self, event: &Value, progress: &mut Progress) {
        let total = tokens(&event["usage"]);
        let seen = self.done.saturating_add(self.current.1);
        let cost = event["total_cost_usd"].as_f64().unwrap_or(0.);
        progress.usage(if total > 0 { total } else { seen }, cost);

        let text = event["result"].as_str().unwrap_or_default().trim();
        if event["subtype"] == "success" && event["is_error"] != true {
            return progress.succeed(text);
        }
        let errors = event["errors"].as_array().into_iter().flatten().filter_map(Value::as_str);
        let mut errors: Vec<&str> = errors.collect();
        errors.extend((!text.is_empty()).then_some(text));
        if errors.is_empty() {
            errors.push(event["subtype"].as_str().unwrap_or("motivo desconocido"));
        }
        progress.fail(&errors.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{Backend, StepStatus};

    use super::*;
    use crate::{engines::Stream, run::RunEvent};

    #[test]
    fn stream_becomes_events_and_readable_log() {
        let mut stream = Stream::new(Backend::Claude);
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
        let used = |tokens, cost_usd| RunEvent::Usage { tokens, cost_usd };
        let id = || "t1".to_owned();
        assert_eq!(
            events,
            [
                used(15, 0.),
                RunEvent::StepStarted {
                    id: id(),
                    tool: "Bash".into(),
                    detail: "cargo test".into()
                },
                used(15, 0.),
                RunEvent::StepEnded { id: id(), status: StepStatus::Failed },
                used(30, 0.),
                used(40, 0.25),
            ]
        );
        assert_eq!(stream.outcome(Some(0), "").unwrap(), "Listo");
    }

    #[test]
    fn failures_are_explained() {
        let run = |line: Value, code| {
            let mut stream = Stream::new(Backend::Claude);
            stream.line(line.to_string().as_bytes());
            stream.outcome(code, "cola").unwrap_err().to_string()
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
    fn credentials_are_minimal_and_never_quoted() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("c.json");
        let write = |expires: u64| {
            let all = json!({"mcpOAuth": {"x": {"accessToken": "MCP"}}, "claudeAiOauth": {
                "accessToken": "ACCESS", "refreshToken": "REFRESH", "expiresAt": expires,
                "scopes": ["user:inference"]}});
            std::fs::write(&source, all.to_string()).unwrap();
        };
        write(u64::MAX);
        let copy = String::from_utf8(credentials(&source).unwrap()).unwrap();
        assert!(copy.contains("ACCESS") && copy.contains("scopes"));
        assert!(!copy.contains("REFRESH") && !copy.contains("MCP"));

        write(1);
        let error = format!("{:#}", credentials(&source).unwrap_err());
        assert!(error.contains("caducado") && !error.contains("ACCESS"));
        std::fs::write(&source, "\"SECRETO").unwrap();
        let error = format!("{:#}", credentials(&source).unwrap_err());
        assert!(!error.contains("SECRETO"), "{error}");
        assert!(credentials(&dir.path().join("no")).is_err());
    }
}
