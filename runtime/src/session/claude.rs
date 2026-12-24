//! Sesiones de Claude Code: un proceso que recibe los mensajes por la entrada. Cada conversación es
//! un fichero de `.claude/projects`, y `--resume` la continúa con el mismo identificador. Un turno
//! cortado no se repite solo: espera al siguiente mensaje.

use std::cell::Cell;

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

/// Claude borra al arrancar las conversaciones sin usar en 30 días. Va en los argumentos para que no
/// lo cambien los ajustes del repositorio.
const SETTINGS: &str = r#"--settings={"cleanupPeriodDays":36500}"#;
/// Petición con la que se pregunta lo ya gastado.
const SPENT: &str = "stardust-gastado";

/// Errores (2.1.358) con los que no se puede seguir la conversación. Los de límite de uso, sesión
/// caducada o red no están: con ellos sigue sirviendo.
const LOST: &[&str] = &[
    // También si el fichero está vacío o ilegible. Si solo falla una parte, sigue con el resto.
    "No conversation found with session ID",
    "Error: --resume requires a valid session ID",
    // Historial que la API rechaza siempre.
    "API Error: 400 due to tool use concurrency issues",
    "Prompt is too long · compacted, but",
];

#[derive(Default)]
pub struct Claude {
    interrupts: u32,
    /// Falta preguntar lo ya gastado.
    ask: Cell<bool>,
    /// Lo gastado antes de este proceso. Si el anterior se cerró bien, Claude lo guardó y lo suma a
    /// su total; si lo mataron, empieza de cero.
    spent_usd: Cell<f64>,
}

impl Provider for Claude {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".claude/projects", ".stardust/.claude/projects")]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(&self, tools: &Tools, engine: &Engine, resume: Option<&str>) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, "")?;
        let args = &mut launch.args;
        args.retain(|arg| arg != "--no-session-persistence");
        args.extend(
            ["--input-format=stream-json", "--include-partial-messages", SETTINGS].map(Into::into),
        );
        args.extend(resume.map(|id| format!("--resume={id}")));
        self.ask.set(resume.is_some());
        self.spent_usd.set(0.);
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        });
        if !self.ask.take() {
            return format!("{message}\n");
        }
        // Contesta antes de empezar el turno.
        let spent = json!({
            "type": "control_request",
            "request_id": SPENT,
            "request": { "subtype": "get_usage" },
        });
        format!("{spent}\n{message}\n")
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
        let response = &event["response"];
        if event["type"] == "control_response" && response["request_id"] == SPENT {
            self.spent_usd.set(usd(&response["response"]["session"]["total_cost_usd"]));
        }
        let mut events = parse(event);
        for event in &mut events {
            if let SessionEvent::TurnEnded { cost_usd, .. } = event {
                *cost_usd = (*cost_usd - self.spent_usd.get()).max(0.);
            }
        }
        events
    }

    fn lost(&self, error: &str) -> bool {
        error.lines().any(|line| LOST.iter().any(|lost| line.starts_with(lost)))
    }

    /// Al reanudar ocupa en memoria entre 6 y 15 veces lo guardado, y el sandbox suele tener 2 GB:
    /// <https://github.com/anthropics/claude-code/issues/79196>.
    fn max_kept_mb(&self) -> u64 {
        64
    }
}

fn usd(value: &Value) -> f64 {
    value.as_f64().filter(|c| c.is_finite()).unwrap_or(0.).max(0.)
}

fn parse(event: &Value) -> Vec<SessionEvent> {
    let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
    let blocks = || event["message"]["content"].as_array().into_iter().flatten();
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            vec![
                SessionEvent::Started { id: string(&event["session_id"], 100) },
                SessionEvent::Model(string(&event["model"], 100)),
            ]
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
            let reason = event["result"]
                .as_str()
                .or(event["errors"][0].as_str())
                .or(event["subtype"].as_str());
            let error =
                failed.then(|| text::truncate(text::clean(reason.unwrap_or("?")), MAX_ERROR));
            vec![SessionEvent::TurnEnded { cost_usd: usd(&event["total_cost_usd"]), error }]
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

    /// Grabado con Claude Code 2.1.358 y una API simulada.
    fn replay(claude: &mut Claude, recording: &str) -> Vec<SessionEvent> {
        recording.lines().flat_map(|l| claude.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn a_resumed_conversation_only_counts_its_own_cost() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/resumed.jsonl");
        let mut claude = Claude::default();
        claude.ask.set(true);
        let first = claude.message("uno");
        assert!(first.lines().count() == 2 && first.contains("get_usage"));
        assert_eq!(claude.message("dos").lines().count(), 1);

        let mut events = replay(&mut claude, recording);
        let Some(SessionEvent::TurnEnded { cost_usd, error: None }) = events.pop() else {
            panic!()
        };
        // El total dice 1.68, pero 0.84 son de antes.
        assert!((cost_usd - 0.84).abs() < 1e-9, "{cost_usd}");
        let id = "toolu_1798128444480351717".to_owned();
        assert_eq!(
            events,
            [
                SessionEvent::Started { id: "90e21e43-2429-484e-9402-7b9008603bf7".into() },
                SessionEvent::Model("claude-opus-5-6".into()),
                SessionEvent::Step {
                    id: id.clone(),
                    tool: "Bash".into(),
                    detail: "echo hecho".into()
                },
                SessionEvent::StepEnded { id, failed: false },
                SessionEvent::Text("\n\n".into()),
                SessionEvent::Text("respuesta ".into()),
                SessionEvent::Text("a ".into()),
                SessionEvent::Text("tool_result:\"hecho\"".into()),
            ]
        );
    }

    #[test]
    fn only_a_useless_conversation_is_lost() {
        let mut claude = Claude::default();
        let events =
            replay(&mut claude, include_str!("../../tests/fixtures/sessions/claude/missing.jsonl"));
        let [SessionEvent::TurnEnded { error: Some(error), .. }] = &events[..] else { panic!() };
        assert!(claude.lost(error));
        assert!(claude.lost(&format!("Claude Code terminó con código 1\n{error}")));
        // Mensajes reales.
        for error in [
            "Failed to authenticate. API Error: 401 OAuth token has expired. Please obtain a new token",
            "Not logged in · Please run /login",
            "API Error: Request rejected (429) · This request would exceed your account's rate limit.",
            "API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)",
            "Prompt is too long · automatic compaction failed: rate limit",
            "Claude Code terminó a la fuerza: seguramente superó el límite de memoria\n",
        ] {
            assert!(!claude.lost(error), "{error}");
        }
    }
}
