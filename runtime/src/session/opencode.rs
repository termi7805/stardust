//! Sesiones de OpenCode: un proceso por mensaje, que continúa la conversación guardada.
//!
//! OpenCode guarda en la misma base de datos las conversaciones y las credenciales que importa de
//! `auth.json`, y solo las importa al crearla. Aquí la clave entra en su configuración, que nunca
//! copia a la base: lo conservado no la contiene aunque el proceso muera a mitad, y cada proceso
//! usa la actual. Las cuentas con OAuth solo funcionan desde la base, así que no se admiten.

use std::cell::RefCell;

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use stardust_core::Engine;

use super::{MAX_ERROR, Provider, SessionEvent};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

const OTHER: &str = "OpenCode ha empezado otra conversación";
const NOT_STARTED: &str = "Standalone server exited before reporting readiness";

#[derive(Default)]
pub struct Opencode {
    /// La conversación que debe continuar el proceso.
    resume: RefCell<Option<String>>,
    /// Lo que se dice antes del primer mensaje.
    place: RefCell<String>,
    cost_usd: f64,
}

impl Provider for Opencode {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".local/share/opencode/stardust", ".local/share/opencode/stardust")]
    }

    fn stays(&self) -> bool {
        false
    }

    fn launch(&self, tools: &Tools, engine: &Engine, resume: Option<&str>) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, "")?;
        // `--continue` no ve las conversaciones archivadas.
        launch.args.retain(|arg| arg != "--archived");
        // Solo en el registro se lee que la base de datos está dañada.
        launch.args.extend(["--print-logs", "--log-level=error"].map(Into::into));
        if resume.is_some() {
            // Si falta la conversación, `--session` crea otra vacía con el mismo identificador y sin
            // avisar. Así, en cambio, se nota: la nueva tiene otro.
            launch.args.push("--continue".into());
        }
        let (_, keys) = launch.files.pop().context("faltan las claves de OpenCode")?;
        launch.files.push((".config/opencode/opencode.json", config(&keys)?));
        // Relativa a `~/.local/share/opencode`.
        launch.env.push(("OPENCODE_DB", "stardust/opencode.db".into()));
        *self.resume.borrow_mut() = resume.map(Into::into);
        *self.place.borrow_mut() = std::mem::take(&mut launch.input);
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        self.cost_usd = 0.;
        match self.resume.get_mut() {
            Some(_) => text.into(),
            None => format!("{}{text}", self.place.get_mut()),
        }
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
        let part = &event["part"];
        let mut events = vec![];
        // Va vacío si falla antes de abrir la conversación.
        if let Some(id) = event["sessionID"].as_str().filter(|id| !id.is_empty()) {
            if self.resume.get_mut().as_ref().is_some_and(|resume| resume != id) {
                let error = Some(OTHER.into());
                return vec![SessionEvent::TurnEnded { cost_usd: 0., error }];
            }
            events.push(SessionEvent::Started { id: id.into() });
        }
        match event["type"].as_str() {
            // Llega entero, no a trozos.
            Some("text") => {
                let text = text::reveal(part["text"].as_str().unwrap_or_default());
                events.push(SessionEvent::Text(format!("\n\n{text}")));
            }
            // Solo avisa de las herramientas cuando acaban. El `id` lo pone el modelo y se repite.
            Some("tool_use") => {
                let (id, state) = (string(&part["partID"], 100), &part["state"]);
                events.extend([
                    SessionEvent::Step {
                        id: id.clone(),
                        tool: string(&part["tool"], 100),
                        detail: engines::detail(&state["input"]),
                    },
                    SessionEvent::StepEnded { id, failed: state["status"] == "error" },
                ]);
            }
            // El coste es el del paso. No hay evento final: vale lo último que se diga.
            Some("step_finish") => {
                let cost = part["cost"].as_f64().filter(|c| c.is_finite());
                self.cost_usd += cost.unwrap_or(0.).max(0.);
                events.push(SessionEvent::TurnEnded { cost_usd: self.cost_usd, error: None });
            }
            // No dice por qué: el motivo está en el registro.
            Some("error") if event["error"]["message"] == NOT_STARTED => {}
            Some("error") => {
                let error = &event["error"];
                let mut reason = error["message"].as_str().unwrap_or("?").to_owned();
                if let Some(status) = error["status"].as_u64() {
                    reason.push_str(&format!(" ({status})"));
                }
                let error = Some(text::truncate(text::clean(&reason), MAX_ERROR));
                events.push(SessionEvent::TurnEnded { cost_usd: self.cost_usd, error });
            }
            _ => {}
        }
        events
    }

    fn lost(&self, error: &str) -> bool {
        [OTHER, "file is not a database", "database disk image is malformed"]
            .iter()
            .any(|known| error.contains(known))
    }
}

/// Configuración con la clave que hay en un `auth.json`.
fn config(auth: &[u8]) -> Result<Vec<u8>> {
    let auth: Map<String, Value> = serde_json::from_slice(auth)?;
    let (provider, value) = auth.into_iter().next().context("sin proveedores")?;
    ensure!(
        value["type"] == "api",
        "las sesiones con OpenCode necesitan una clave de API, y la cuenta de {provider} está \
         conectada de otra forma: elige un modelo de un proveedor con clave"
    );
    let settings = json!({ "apiKey": value["key"] });
    Ok(json!({ "providers": { provider: { "settings": settings } } }).to_string().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/sessions/opencode/", $name))
        };
    }

    fn replay(provider: &mut Opencode, lines: &str) -> Vec<SessionEvent> {
        provider.message("hola");
        let events = lines.lines().map(|line| serde_json::from_str(line).unwrap());
        events.flat_map(|event| provider.parse(&event)).collect()
    }

    #[test]
    fn recordings_are_understood() {
        let mut opencode = Opencode::default();
        let id = "ses_d5733b7e0ffek166vyXuanWxDA";
        let started = || SessionEvent::Started { id: id.into() };
        let text = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        let ended = |cost_usd| SessionEvent::TurnEnded { cost_usd, error: None };
        let step = "prt_2a8cc4e21001JMS4sHRcjKbpoE".to_owned();
        let mut events = replay(&mut opencode, recording!("tools.jsonl"));
        events.dedup_by(|a, b| a == b && *a == started());
        events.retain(|event| *event != started());
        assert_eq!(
            events,
            [
                text("voy a mirar"),
                SessionEvent::Step {
                    id: step.clone(),
                    tool: "shell".into(),
                    detail: "echo SALIDA; sleep 0.2".into()
                },
                SessionEvent::StepEnded { id: step, failed: false },
                ended(0.02),
                text("respuesta a 4"),
                ended(0.04),
            ]
        );

        // El coste empieza de cero en cada proceso.
        *opencode.resume.get_mut() = Some(id.into());
        let events = replay(&mut opencode, recording!("resumed.jsonl"));
        assert_eq!(events.first(), Some(&started()));
        assert_eq!(events.last(), Some(&ended(0.02)));

        let events = replay(&mut opencode, recording!("invalid-key.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(error), .. }) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(error, "Invalid API key. (401)");
        assert!(!opencode.lost(error));
    }

    #[test]
    fn a_missing_conversation_is_noticed() {
        let mut opencode = Opencode::default();
        *opencode.resume.get_mut() = Some("ses_otra".into());
        let events = replay(&mut opencode, recording!("resumed.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(error), .. }) = events.first() else {
            panic!("{events:?}")
        };
        assert!(opencode.lost(error));
        // Con la base dañada, el motivo solo sale por la salida de error.
        assert_eq!(replay(&mut opencode, recording!("broken-database.jsonl")), []);
        assert!(opencode.lost("[cause]: SQLiteError: file is not a database"));
        for other in ["429 rate limit", "fetch failed", "Model unavailable: a/b"] {
            assert!(!opencode.lost(other));
        }
    }

    #[test]
    fn only_api_keys_enter_the_configuration() {
        let key = config(br#"{"uno":{"type":"api","key":"CLAVE"}}"#).unwrap();
        let expected = json!({"providers": {"uno": {"settings": {"apiKey": "CLAVE"}}}});
        assert_eq!(serde_json::from_slice::<Value>(&key).unwrap(), expected);
        let oauth = config(br#"{"dos":{"type":"oauth","access":"ACCESO"}}"#).unwrap_err();
        assert!(
            oauth.to_string().contains("clave de API") && !oauth.to_string().contains("ACCESO")
        );
    }
}
