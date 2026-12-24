//! Antigravity (`agy`) en modo no interactivo.

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::Backend;

use super::{Launch, Parser, Progress, enter, sum};
use crate::sandbox::Tools;

const MAX_PENDING: usize = 16 * 1024;

/// `--no-server` evita que delegue el trabajo en un servidor de fuera del sandbox. No pide
/// permisos porque el sandbox es la barrera.
pub fn launch(tools: &Tools, model: Option<&str>, prompt: &str) -> Result<Launch> {
    let mut args: Vec<String> = [
        "--no-server",
        "--output-format=stream-json",
        "--input-format=stream-json",
        "--dangerously-skip-permissions",
    ]
    .map(Into::into)
    .into();
    args.extend(model.map(|m| format!("--model={m}")));
    let message = json!({ "role": "user", "content": super::with_place(prompt) });
    let launch = Launch {
        args,
        input: format!("{}\n", json!({ "event": "user", "message": message })),
        env: vec![("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true".into())],
        ..Launch::default()
    };
    let mut launch = enter(tools, Backend::Antigravity, launch)?;
    if launch.account.is_none() {
        // La variable con la clave no basta: <https://antigravity.google/docs/install>.
        let settings = br#"{"modelProvider":"gemini"}"#.to_vec();
        launch.files.push((".gemini/antigravity-cli/settings.json", settings));
    }
    Ok(launch)
}

#[derive(Default)]
pub struct Events {
    /// Texto que llega a trozos.
    pending: String,
    tokens: u64,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        match event["event"].as_str() {
            Some("init") => progress.model(&event["init"]["model"]),
            Some("step_update") => self.step(&event["step_update"], progress),
            Some("result") => {
                self.flush(progress);
                let result = &event["result"];
                let total = tokens(&result["usage"]);
                progress.usage(if total > 0 { total } else { self.tokens }, 0.);
                if result["status"] == "SUCCESS" {
                    progress.succeed(result["response"].as_str().unwrap_or_default());
                } else {
                    progress.fail(result["error"].as_str().unwrap_or("motivo desconocido"));
                }
            }
            _ => {}
        }
    }
}

fn tokens(usage: &Value) -> u64 {
    sum(usage, &["input_tokens", "output_tokens", "thinking_tokens"])
}

impl Events {
    fn step(&mut self, step: &Value, progress: &mut Progress) {
        let active = step["state"] == "ACTIVE";
        if let Some(text) = step["text_delta"].as_str() {
            self.pending.push_str(text);
        }
        if !active || self.pending.len() > MAX_PENDING {
            self.flush(progress);
        }
        if step["step_type"] == "tool" {
            let id = step["step_index"].to_string();
            let info = &step["tool_info"];
            if !progress.is_open(&id) {
                progress.start(&id, step["tool_name"].as_str().unwrap_or("?"), &info["parameters"]);
            }
            if !active {
                let output = info["output"].as_str().or(info["error"]["message"].as_str());
                progress.end(&id, output.unwrap_or_default(), step["state"] == "ERROR");
            }
        }
        let used = tokens(&step["usage"]);
        if used > 0 {
            self.tokens = self.tokens.saturating_add(used);
            progress.usage(self.tokens, 0.);
        }
    }

    fn flush(&mut self, progress: &mut Progress) {
        let text = std::mem::take(&mut self.pending);
        if !text.trim().is_empty() {
            progress.say(text.trim_end());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engines::tests::{replay, steps},
        run::RunEvent,
    };

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/perigee/antigravity-cli/", $name))
        };
    }

    #[test]
    fn recordings_are_understood() {
        let (outcome, log, events) =
            replay(Backend::Antigravity, recording!("tools.jsonl"), Some(0));
        assert_eq!(outcome.unwrap(), "hecho");
        assert!(log.starts_with("modelo: gemini-4-carbon\n▶ run_command: echo hello\n"), "{log}");
        assert!(log.ends_with("hecho\n"), "{log}");
        assert_eq!(steps(&events), ["+run_command", "ok"]);
        assert_eq!(events.last(), Some(&RunEvent::Usage { tokens: 54693, cost_usd: 0. }));

        let fail = |text| replay(Backend::Antigravity, text, Some(1)).0.unwrap_err().to_string();
        assert!(fail(recording!("usage-limit.synthetic.jsonl")).contains("límite de uso"));
        assert!(fail(recording!("unknown-model.jsonl")).contains("no reconoce el modelo"));
        assert!(fail(recording!("not-logged-in.jsonl")).contains("la sesión de"));
    }
}
