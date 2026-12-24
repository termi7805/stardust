//! Sesiones de Antigravity (`agy`): un proceso que recibe los mensajes por la entrada. Un mensaje
//! enviado antes de tiempo espera a que acabe el turno.

use std::{cell::RefCell, collections::HashSet, time::Duration};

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
pub struct Antigravity {
    process: RefCell<Process>,
}

/// Lo que se sabe del proceso en marcha.
#[derive(Default)]
struct Process {
    resume: Option<String>,
    /// Ya sabe dónde trabaja.
    placed: bool,
    /// Ha llegado algo más que el eco del mensaje.
    moving: bool,
    /// Pasos sin terminar.
    open: HashSet<String>,
    /// El último paso con texto.
    writing: Option<String>,
}

impl Provider for Antigravity {
    /// Basta con esto: cada conversación es una base SQLite. El token vive un nivel más arriba.
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".gemini/antigravity-cli/conversations", ".gemini/antigravity-cli/conversations")]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(&self, tools: &Tools, engine: &Engine, resume: Option<&str>) -> Result<Launch> {
        let resume = resume.map(str::to_owned);
        let mut launch = engines::launch(tools, engine, "")?;
        // Un mensaje como `/model` cerraría el proceso.
        launch.args.push("--disable-slash-commands".into());
        launch.args.extend(resume.iter().map(|id| format!("--conversation={id}")));
        self.process.replace(Process { placed: resume.is_some(), resume, ..Default::default() });
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        let placed = std::mem::replace(&mut self.process.get_mut().placed, true);
        let text = if placed { text.to_owned() } else { engines::with_place(text) };
        let message = json!({ "role": "user", "content": text });
        format!("{}\n", json!({ "event": "user", "message": message }))
    }

    // Sin `interrupt`: un `control_request` cierra la sesión con un error. Al matarlo, la
    // conversación conserva hasta el último paso.

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        self.process.get_mut().parse(event)
    }

    fn lost(&self, error: &str) -> bool {
        // Lo mismo si el fichero falta que si está dañado. Los errores del modelo no son así.
        error.lines().any(|line| {
            let line = line.trim();
            let line = line.strip_prefix("error: ").unwrap_or(line);
            line.starts_with("conversation \"") && line.ends_with("\" not found")
        })
    }

    /// Hay informes de que a veces se queda parado al reanudar, después de `init`. Un modelo puede
    /// pensar varios minutos sin escribir nada.
    fn start_limit(&self) -> Option<Duration> {
        Some(Duration::from_secs(5 * 60))
    }

    fn moving(&self) -> bool {
        self.process.borrow().moving
    }
}

impl Process {
    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        match event["event"].as_str() {
            Some("init") => {
                let id = event["conversation_id"].as_str().unwrap_or_default();
                if let Some(old) = self.resume.take().filter(|old| old != id) {
                    // Ha empezado otra sin decirlo: que reciba lo hablado.
                    let error = Some(format!("conversation \"{old}\" not found"));
                    return vec![SessionEvent::TurnEnded { cost_usd: 0., error }];
                }
                let model = event["init"]["model"].as_str();
                let model = model.map(|m| SessionEvent::Model(text::one_line(m, 100)));
                [SessionEvent::Started { id: id.into() }].into_iter().chain(model).collect()
            }
            Some("step_update") => self.step(&event["step_update"]),
            Some("result") => {
                self.moving = true;
                self.open.clear();
                let result = &event["result"];
                let error = (result["status"] != "SUCCESS").then(|| {
                    let reason = result["error"].as_str().or(result["status"].as_str());
                    text::truncate(text::clean(reason.unwrap_or("motivo desconocido")), MAX_ERROR)
                });
                // No dice lo que cuesta.
                vec![SessionEvent::TurnEnded { cost_usd: 0., error }]
            }
            _ => vec![],
        }
    }

    fn step(&mut self, step: &Value) -> Vec<SessionEvent> {
        let kind = step["step_type"].as_str().unwrap_or_default();
        // Los reintentos por límite de uso o red llegan como `error_message`: no está parado.
        self.moving |= !matches!(kind, "user_input" | "system_message");
        // La numeración vuelve a empezar en cada conversación.
        let conversation = step["conversation_id"].as_str().unwrap_or_default();
        let id = text::one_line(&format!("{}-{conversation}", step["step_index"]), 100);
        let mut events = vec![];
        if let Some(text) = step["text_delta"].as_str() {
            // Separa los párrafos de antes y después de usar una herramienta.
            if self.writing.as_ref() != Some(&id) {
                self.writing = Some(id.clone());
                events.push(SessionEvent::Text("\n\n".into()));
            }
            events.push(SessionEvent::Text(text::reveal(text)));
        }
        if kind == "tool" {
            if self.open.insert(id.clone()) {
                events.push(SessionEvent::Step {
                    id: id.clone(),
                    tool: text::one_line(step["tool_name"].as_str().unwrap_or("?"), 100),
                    detail: engines::detail(&step["tool_info"]["parameters"]),
                });
            }
            if step["state"] != "ACTIVE" {
                self.open.remove(&id);
                events.push(SessionEvent::StepEnded { id, failed: step["state"] == "ERROR" });
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/sessions/antigravity/", $name))
        };
    }

    fn replay(agent: &mut Antigravity, lines: &str) -> Vec<SessionEvent> {
        lines.lines().flat_map(|l| agent.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn resuming(id: &str) -> Antigravity {
        let process = Process { resume: Some(id.into()), placed: true, ..Default::default() };
        Antigravity { process: process.into() }
    }

    fn id_of(lines: &str) -> String {
        let init: Value = serde_json::from_str(lines.lines().next().unwrap()).unwrap();
        init["conversation_id"].as_str().unwrap().into()
    }

    fn ended(events: &[SessionEvent]) -> Vec<Option<String>> {
        let error = |e: &SessionEvent| match e {
            SessionEvent::TurnEnded { error, .. } => Some(error.clone()),
            _ => None,
        };
        events.iter().filter_map(error).collect()
    }

    #[test]
    fn translates_recordings() {
        let events = replay(&mut Antigravity::default(), recording!("two-turns.jsonl"));
        let id = id_of(recording!("two-turns.jsonl"));
        assert_eq!(events[0], SessionEvent::Started { id: id.clone() });
        let text = |events: &[SessionEvent]| -> String {
            let text = |e: &SessionEvent| match e {
                SessionEvent::Text(text) => Some(text.clone()),
                _ => None,
            };
            events.iter().filter_map(text).collect()
        };
        assert_eq!(text(&events), "\n\nveo PRIMERO\n\n\nveo PRIMERO+SEGUNDO\n");
        let steps: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Step { tool, detail, .. } => Some(format!("{tool}: {detail}")),
                SessionEvent::StepEnded { failed, .. } => Some(format!("mal: {failed}")),
                _ => None,
            })
            .collect();
        assert_eq!(steps, ["run_command: echo hola", "mal: false"]);
        assert_eq!(ended(&events), [None, None]);

        // El programa real continúa la misma conversación, con lo que se habló antes.
        assert_eq!(id_of(recording!("resumed.jsonl")), id);
        let events = replay(&mut resuming(&id), recording!("resumed.jsonl"));
        assert_eq!(text(&events), "\n\nveo PRIMERO+SEGUNDO+TERCERO\n");
        assert_eq!(ended(&events), [None]);
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let lost = |lines| {
            let mut agent = resuming(&id_of(recording!("resumed.jsonl")));
            let errors = ended(&replay(&mut agent, lines));
            agent.lost(errors[0].as_ref().unwrap())
        };
        assert!(lost(recording!("lost.jsonl")));
        assert!(!lost(recording!("unauthenticated.jsonl")));

        let agent = Antigravity::default();
        assert!(
            agent.lost("Antigravity terminó con código 1\nerror: conversation \"x\" not found\n")
        );
        for error in [
            "agent executor error: generating and executing: Error 429, Message: quota, Status: RESOURCE_EXHAUSTED, Details: []",
            "There was a network issue connecting to the server, please try again.",
            "authentication failed or timed out",
            "Error 404, Message: model not found, Status: NOT_FOUND",
            "interrupted",
        ] {
            assert!(!agent.lost(error), "{error}");
        }

        // Si empezara otra conversación sin avisar, tampoco sirve.
        let events = replay(&mut resuming("otra"), recording!("resumed.jsonl"));
        assert!(agent.lost(ended(&events)[0].as_ref().unwrap()));
    }

    #[test]
    fn echoes_are_not_signs_of_life() {
        let mut agent = Antigravity::default();
        let mut lines = recording!("unauthenticated.jsonl").lines();
        for kind in ["\"init\"", "user_input", "system_message", "error_message"] {
            assert!(!agent.moving(), "{kind}");
            let line = lines.next().unwrap();
            assert!(line.contains(kind), "{line}");
            replay(&mut agent, line);
        }
        assert!(agent.moving());
    }

    #[test]
    fn a_new_conversation_learns_the_place() {
        let mut agent = Antigravity::default();
        assert!(agent.message("uno").contains("worktree"));
        assert!(!agent.message("dos").contains("worktree"));
        assert!(!resuming("x").message("tres").contains("worktree"));
    }
}
