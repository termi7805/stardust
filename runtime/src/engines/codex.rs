//! Codex en modo no interactivo (`codex exec --json`).

use std::{path::Path, time::SystemTime};

use anyhow::{Context, Result, ensure};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{Launch, Parser, Progress, read_session, sum};

/// Sin su sandbox ni sus permisos, porque ya corre dentro del nuestro. Sin la configuración del
/// usuario, donde están sus MCP.
pub fn launch(session: &Path, model: Option<&str>, prompt: &str) -> Result<Launch> {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--color=never",
        "--skip-git-repo-check",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--dangerously-bypass-approvals-and-sandbox",
    ]
    .map(Into::into)
    .into();
    args.extend(model.map(|m| format!("--model={m}")));
    // La tarea llega por la entrada estándar.
    args.push("-".into());
    let (session, long_lived_key) = credentials(session)?;
    Ok(Launch {
        args,
        input: super::with_place(prompt),
        session: (".codex/auth.json", session),
        env: vec![],
        long_lived_key,
    })
}

/// Clave de API (`true`) o sesión de ChatGPT sin el token de renovación. Codex exige que el campo
/// exista.
fn credentials(source: &Path) -> Result<(Vec<u8>, bool)> {
    let all = read_session(
        source,
        "falta iniciar sesión en Codex: `codex login`. Si ya la tenías, está en el llavero del \
         sistema: añade esto a ~/.codex/config.toml y vuelve a entrar: \
         `cli_auth_credentials_store = \"file\"`",
    )?;
    if let Some(key) = all["OPENAI_API_KEY"].as_str() {
        return Ok((json!({ "OPENAI_API_KEY": key }).to_string().into_bytes(), true));
    }
    let mut tokens = all["tokens"].clone();
    let access =
        tokens["access_token"].as_str().context("falta iniciar sesión en Codex: `codex login`")?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs();
    ensure!(
        expiry(access).is_none_or(|at| at > now + 60),
        "la sesión de Codex ha caducado. Para renovarla, ábrelo en una terminal: `codex`"
    );
    tokens["refresh_token"] = "".into();
    // Con una fecha antigua intentaría renovarla.
    let now = jiff::Timestamp::now().to_string();
    let session = json!({ "OPENAI_API_KEY": null, "tokens": tokens, "last_refresh": now });
    Ok((session.to_string().into_bytes(), false))
}

/// Caducidad de un JWT, si la dice.
fn expiry(token: &str) -> Option<u64> {
    let payload = BASE64_URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    serde_json::from_slice::<Value>(&payload).ok()?["exp"].as_u64()
}

#[derive(Default)]
pub struct Events {
    tokens: u64,
    last: String,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        let item = &event["item"];
        match event["type"].as_str() {
            Some("item.started") => start(item, progress),
            Some("item.completed") => {
                let text = item["text"].as_str().unwrap_or_default();
                match item["type"].as_str() {
                    Some("agent_message") => {
                        progress.say(text);
                        self.last = text.into();
                    }
                    Some("error") => progress.say(item["message"].as_str().unwrap_or_default()),
                    _ => {
                        // Los cambios de archivos llegan ya terminados.
                        start(item, progress);
                        let output = item["aggregated_output"].as_str().unwrap_or_default();
                        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                        progress.end(item["id"].as_str().unwrap_or_default(), output, failed);
                    }
                }
            }
            Some("turn.completed") => {
                // La entrada incluye lo leído de caché; la salida, el razonamiento.
                let usage = &event["usage"];
                let input = sum(usage, &["input_tokens"])
                    .saturating_sub(sum(usage, &["cached_input_tokens"]));
                let output = sum(usage, &["output_tokens"]);
                self.tokens = self.tokens.saturating_add(input).saturating_add(output);
                progress.usage(self.tokens, 0.);
                progress.succeed(&self.last);
            }
            Some("turn.failed") => {
                progress.fail(event["error"]["message"].as_str().unwrap_or("motivo desconocido"));
            }
            // Puede ser un corte del que se recupera; si no, sigue `turn.failed`.
            Some("error") => progress.say(event["message"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
}

fn start(item: &Value, progress: &mut Progress) {
    let (tool, input) = match item["type"].as_str() {
        Some("command_execution") => ("Bash", &item["command"]),
        Some("file_change") => ("Edit", &item["changes"][0]["path"]),
        Some("mcp_tool_call") => ("MCP", &item["tool"]),
        Some("web_search") => ("WebSearch", &item["query"]),
        _ => return,
    };
    let id = item["id"].as_str().unwrap_or_default();
    if !progress.is_open(id) {
        progress.start(id, tool, input);
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::Backend;

    use super::*;
    use crate::engines::tests::{replay, steps};

    #[test]
    fn events_become_progress() {
        // Escrito a partir del código de Codex 0.180: no hay grabaciones reales.
        let (outcome, log, events) = replay(
            Backend::Codex,
            r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.started"}
{"type":"item.started","item":{"id":"i1","type":"command_execution","command":"ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"ls","aggregated_output":"a.txt\n","exit_code":0,"status":"completed"}}
{"type":"item.completed","item":{"id":"i2","type":"file_change","changes":[{"path":"b.txt","kind":"add"}],"status":"failed"}}
{"type":"item.completed","item":{"id":"i3","type":"agent_message","text":"Hecho"}}
{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":7,"reasoning_output_tokens":3}}"#,
            Some(0),
        );
        assert_eq!(outcome.unwrap(), "Hecho");
        assert_eq!(log, "▶ Bash: ls\n  │ a.txt\n▶ Edit: b.txt\nHecho\n");
        assert_eq!(steps(&events), ["+Bash", "ok", "+Edit", "mal"]);
        assert_eq!(events.last(), Some(&crate::run::RunEvent::Usage { tokens: 47, cost_usd: 0. }));

        let fail = |message: &str| {
            let line = json!({"type": "turn.failed", "error": {"message": message}}).to_string();
            replay(Backend::Codex, &line, Some(1)).0.unwrap_err().to_string()
        };
        assert!(fail("You've hit your usage limit").contains("límite de uso"));
        assert!(fail("The 'x' model is not supported when using Codex").contains("modelo"));
        assert!(fail("unexpected status 401 Unauthorized").contains("sesión"));
    }

    #[test]
    fn credentials_are_minimal() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("auth.json");
        let write = |value: Value| std::fs::write(&source, value.to_string()).unwrap();
        let read = || credentials(&source).map(|(b, _)| String::from_utf8(b).unwrap());
        let jwt = |exp: u64| {
            format!("x.{}.y", BASE64_URL_SAFE_NO_PAD.encode(json!({ "exp": exp }).to_string()))
        };
        write(
            json!({"OPENAI_API_KEY": null, "tokens": {"id_token": "ID", "refresh_token": "RENOVAR",
            "access_token": jwt(u64::MAX), "account_id": "CUENTA"}}),
        );
        let copy = read().unwrap();
        assert!(copy.contains("CUENTA") && !copy.contains("RENOVAR"), "{copy}");
        write(json!({"tokens": {"access_token": jwt(1)}}));
        assert!(read().unwrap_err().to_string().contains("caducado"));
        write(json!({"OPENAI_API_KEY": "CLAVE", "otra": "NO"}));
        assert_eq!(read().unwrap(), r#"{"OPENAI_API_KEY":"CLAVE"}"#);
        write(json!({}));
        assert!(read().is_err());
    }
}
