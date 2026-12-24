//! Claude Code en modo no interactivo: argumentos, credenciales y flujo `stream-json`.

use std::{collections::HashSet, io::Write, path::Path, time::SystemTime};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use stardust_core::StepStatus;
use tempfile::NamedTempFile;

use crate::{run::RunEvent, text};

const EXPIRED: &str =
    "la sesión de Claude ha caducado: abre `claude` en una terminal para renovarla y reintenta";
/// El daemon guarda los pasos en memoria; los siguientes solo aparecen en el log.
const MAX_STEPS: usize = 2000;
const MAX_SUMMARY: usize = 16 * 1024;
const MAX_RESULT_LINES: usize = 40;

/// El sandbox es la barrera, así que Claude no pregunta. Sin MCP: ni los del repositorio ni los
/// conectores de la cuenta, que darían acceso a datos del usuario ajenos a la tarea.
pub fn args(model: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--print",
        "--output-format=stream-json",
        "--verbose",
        "--permission-mode=bypassPermissions",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--no-chrome",
        "--append-system-prompt=Trabajas en un worktree aislado de Stardust. El directorio .git es \
         de solo lectura: no hagas commits ni cambies de rama; Stardust guarda tus cambios al \
         terminar.",
    ]
    .map(Into::into)
    .into();
    args.extend(model.map(|m| format!("--model={m}")));
    args
}

pub const ENV: &[(&str, &str)] = &[
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
];

/// Copia mínima de las credenciales para montar en el sandbox; se borra al soltarla.
///
/// Quita los tokens de MCP, ajenos a la tarea, y el de renovación: si el sandbox lo gastara, no
/// podría guardar el nuevo y cerraría la sesión del usuario.
pub fn credentials(source: &Path, dir: &Path) -> Result<NamedTempFile> {
    let raw = std::fs::read(source).ok().with_context(|| {
        format!("no hay sesión de Claude en {}: abre `claude` para iniciarla", source.display())
    })?;
    // Sin el error de serde, que podría citar el contenido.
    let mut all: Value =
        serde_json::from_slice(&raw).ok().context("las credenciales de Claude están dañadas")?;
    let mut oauth = all["claudeAiOauth"].take();
    ensure!(
        oauth["accessToken"].is_string(),
        "no hay sesión de suscripción de Claude: abre `claude` para iniciarla"
    );
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis() as u64;
    ensure!(oauth["expiresAt"].as_u64().is_none_or(|at| at > now + 60_000), EXPIRED);
    if let Some(fields) = oauth.as_object_mut() {
        fields.retain(|key, _| !key.starts_with("refreshToken"));
    }
    let mut file = crate::sandbox::private_file(dir)?;
    serde_json::to_writer(&mut file, &json!({ "claudeAiOauth": oauth }))?;
    file.flush()?;
    Ok(file)
}

/// Interpreta la salida de Claude. No es de confianza: el agente puede escribir en ella.
#[derive(Default)]
pub struct Stream {
    open: HashSet<String>,
    steps: usize,
    /// Tokens de los mensajes terminados y del que está en curso.
    done: u64,
    current: (String, u64),
    pub result: Option<Result<String, String>>,
}

/// Sin las lecturas de caché, que repiten el contexto en cada turno e inflarían el total.
fn tokens(usage: &Value) -> u64 {
    ["input_tokens", "output_tokens", "cache_creation_input_tokens"]
        .iter()
        .filter_map(|key| usage[key].as_u64())
        .fold(0, u64::saturating_add)
}

fn detail(input: &Value) -> String {
    let keys = ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"];
    match keys.iter().find_map(|key| input[key].as_str()) {
        Some(text) => text::one_line(text, 200),
        None => text::one_line(&input.to_string(), 200),
    }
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

impl Stream {
    /// Procesa una línea; añade texto legible a `log` y los cambios a `events`.
    pub fn line(&mut self, line: &[u8], log: &mut String, events: &mut Vec<RunEvent>) {
        if line.trim_ascii().is_empty() {
            return;
        }
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            // Errores que `claude` imprime como texto antes de empezar.
            log.push_str(&String::from_utf8_lossy(line));
            log.push('\n');
            return;
        };
        match message["type"].as_str() {
            Some("system") if message["subtype"] == "init" => {
                if let Some(model) = message["model"].as_str() {
                    log.push_str(&format!("modelo: {}\n", text::one_line(model, 100)));
                }
            }
            Some("assistant") => self.assistant(&message["message"], log, events),
            Some("user") => {
                for block in message["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        self.tool_result(block, log, events);
                    }
                }
            }
            Some("result") => self.finish(&message, log, events),
            _ => {}
        }
    }

    fn assistant(&mut self, message: &Value, log: &mut String, events: &mut Vec<RunEvent>) {
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    log.push_str(block["text"].as_str().unwrap_or_default());
                    log.push('\n');
                }
                Some("tool_use") => {
                    let id = text::one_line(block["id"].as_str().unwrap_or_default(), 100);
                    let tool = text::one_line(block["name"].as_str().unwrap_or("?"), 100);
                    let detail = detail(&block["input"]);
                    log.push_str(&format!("▶ {tool}: {detail}\n"));
                    if self.steps < MAX_STEPS && self.open.insert(id.clone()) {
                        self.steps += 1;
                        events.push(RunEvent::StepStarted { id, tool, detail });
                    }
                }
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
            let tokens = self.done.saturating_add(count);
            events.push(RunEvent::Usage { tokens, cost_usd: 0. });
        }
    }

    fn tool_result(&mut self, block: &Value, log: &mut String, events: &mut Vec<RunEvent>) {
        let failed = block["is_error"] == true;
        let content = content_text(&block["content"]);
        let mut lines = content.lines();
        for line in lines.by_ref().take(MAX_RESULT_LINES) {
            log.push_str(if failed { "  ✗ " } else { "  │ " });
            log.push_str(line);
            log.push('\n');
        }
        let hidden = lines.count();
        if hidden > 0 {
            log.push_str(&format!("  │ … {hidden} líneas más\n"));
        }
        let id = text::one_line(block["tool_use_id"].as_str().unwrap_or_default(), 100);
        if self.open.remove(&id) {
            let status = if failed { StepStatus::Failed } else { StepStatus::Ok };
            events.push(RunEvent::StepEnded { id, status });
        }
    }

    fn finish(&mut self, message: &Value, log: &mut String, events: &mut Vec<RunEvent>) {
        let total = tokens(&message["usage"]);
        let seen = self.done.saturating_add(self.current.1);
        let cost_usd = message["total_cost_usd"].as_f64().filter(|c| *c >= 0.).unwrap_or(0.);
        events.push(RunEvent::Usage { tokens: if total > 0 { total } else { seen }, cost_usd });

        let ok = message["subtype"] == "success" && message["is_error"] != true;
        for id in self.open.drain() {
            let status = if ok { StepStatus::Ok } else { StepStatus::Failed };
            events.push(RunEvent::StepEnded { id, status });
        }
        let text = message["result"].as_str().unwrap_or_default().trim();
        self.result = Some(if ok {
            Ok(text::truncate(text::clean(text), MAX_SUMMARY))
        } else {
            let mut errors: Vec<&str> = message["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            errors.extend((!text.is_empty()).then_some(text));
            if errors.is_empty() {
                errors.push(message["subtype"].as_str().unwrap_or("motivo desconocido"));
            }
            let error = text::truncate(text::clean(&errors.join("\n")), 2000);
            log.push_str(&format!("✗ {error}\n"));
            Err(error)
        });
    }

    /// Veredicto final, con el código de salida y las últimas líneas del log.
    pub fn outcome(self, code: Option<i32>, tail: &str) -> Result<String> {
        match self.result {
            Some(Ok(summary)) if code == Some(0) => Ok(summary),
            Some(Err(error)) if is_auth(&error) => bail!("{EXPIRED} ({error})"),
            Some(Err(error)) => bail!("Claude terminó con error: {error}"),
            None if is_auth(tail) => bail!("{EXPIRED}\n{tail}"),
            result => bail!(
                "Claude terminó {}{}\n{tail}",
                crate::run::describe_exit(code),
                if result.is_none() { " sin dar un resultado" } else { "" }
            ),
        }
    }
}

fn is_auth(error: &str) -> bool {
    ["authentication_error", "OAuth", "/login", "401"].iter().any(|s| error.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_becomes_events_and_readable_log() {
        let mut stream = Stream::default();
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
            stream.line(line.to_string().as_bytes(), &mut log, &mut events);
        }
        stream.line(b"no es json", &mut log, &mut events);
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
            let mut stream = Stream::default();
            stream.line(line.to_string().as_bytes(), &mut String::new(), &mut vec![]);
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
        let file = credentials(&source, dir.path()).unwrap();
        let copy = std::fs::read_to_string(file.path()).unwrap();
        assert!(copy.contains("ACCESS") && copy.contains("scopes"));
        assert!(!copy.contains("REFRESH") && !copy.contains("MCP"));
        let path = file.path().to_owned();
        drop(file);
        assert!(!path.exists());

        write(1);
        let error = format!("{:#}", credentials(&source, dir.path()).unwrap_err());
        assert!(error.contains("caducado") && !error.contains("ACCESS"));
        std::fs::write(&source, "\"SECRETO").unwrap();
        let error = format!("{:#}", credentials(&source, dir.path()).unwrap_err());
        assert!(!error.contains("SECRETO"), "{error}");
        assert!(credentials(&dir.path().join("no"), dir.path()).is_err());
    }
}
