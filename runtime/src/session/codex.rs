//! Sesiones de Codex: un proceso `codex exec` por mensaje, que continúa la conversación guardada.

use std::{cell::Cell, collections::HashSet};

use anyhow::Result;
use serde_json::Value;
use stardust_core::Engine;

use super::{MAX_ERROR, Provider, SessionEvent};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

#[derive(Default)]
pub struct Codex {
    /// Lo que debe saber del sitio donde trabaja una conversación nueva; al reanudarla ya lo sabe.
    place: Cell<String>,
    open: HashSet<String>,
}

impl Provider for Codex {
    /// Sus bases de datos son índices que rehace a partir de esto.
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".codex/sessions", ".codex/sessions")]
    }

    fn stays(&self) -> bool {
        false
    }

    fn launch(&self, tools: &Tools, engine: &Engine, resume: Option<&str>) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, "")?;
        launch.args.retain(|arg| arg != "--ephemeral");
        self.place.set(match resume {
            Some(id) => {
                // Las opciones van antes: `resume` no admite todas las de `exec`.
                let stdin = launch.args.len() - 1;
                launch.args.splice(stdin..stdin, ["resume".into(), id.into()]);
                String::new()
            }
            None => std::mem::take(&mut launch.input),
        });
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        self.place.take() + text
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
        let ended = |error| {
            // Codex no dice lo que cuesta.
            vec![SessionEvent::TurnEnded { cost_usd: 0., error }]
        };
        let item = &event["item"];
        match event["type"].as_str() {
            Some("thread.started") => {
                // Cada proceso vuelve a numerar sus pasos desde el principio.
                self.open.clear();
                vec![SessionEvent::Started { id: string(&event["thread_id"], 200) }]
            }
            Some("item.started") => self.step(item).into_iter().collect(),
            Some("item.completed") => match item["type"].as_str() {
                Some("agent_message") => paragraph(&item["text"]),
                // Los avisos, como que no conoce el modelo, no son de la conversación.
                Some("error") if item["severity"] != "warning" => paragraph(&item["message"]),
                _ => {
                    // Puede llegar ya terminado, sin haber empezado.
                    let mut events: Vec<_> = self.step(item).into_iter().collect();
                    let id = string(&item["id"], 100);
                    if self.open.remove(&id) {
                        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                        events.push(SessionEvent::StepEnded { id, failed });
                    }
                    events
                }
            },
            Some("turn.completed") => ended(None),
            Some("turn.failed") => {
                let reason = event["error"]["message"].as_str().unwrap_or("motivo desconocido");
                ended(Some(text::truncate(text::clean(reason), MAX_ERROR)))
            }
            // `error` es un corte del que aún puede recuperarse; si no, sigue `turn.failed`.
            _ => vec![],
        }
    }

    /// Solo lo que dice cuando falta o está dañado lo guardado. La cuota, la red y las
    /// credenciales fallan después, con la conversación ya abierta.
    fn lost(&self, error: &str) -> bool {
        error.contains("thread/resume failed")
            && ["no rollout found", "failed to read session metadata"]
                .iter()
                .any(|reason| error.contains(reason))
    }
}

impl Codex {
    /// El paso que empieza, si es uno que se muestra y no había empezado.
    fn step(&mut self, item: &Value) -> Option<SessionEvent> {
        let (tool, input) = match item["type"].as_str()? {
            "command_execution" => ("Bash", &item["command"]),
            "file_change" => ("Edit", &item["changes"][0]["path"]),
            "mcp_tool_call" => ("MCP", &item["tool"]),
            "web_search" => ("WebSearch", &item["query"]),
            _ => return None,
        };
        let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
        let new = self.open.insert(id.clone());
        new.then(|| SessionEvent::Step { id, tool: tool.into(), detail: engines::detail(input) })
    }
}

/// Los mensajes llegan enteros: una línea en blanco los separa.
fn paragraph(text: &Value) -> Vec<SessionEvent> {
    let text = text::reveal(text.as_str().unwrap_or_default().trim());
    if text.is_empty() { vec![] } else { vec![SessionEvent::Text(format!("\n\n{text}"))] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grabaciones de Codex 0.180.0 reanudando una conversación, con una API simulada.
    fn replay(lines: &str) -> Vec<SessionEvent> {
        let mut codex = Codex::default();
        lines.lines().flat_map(|l| codex.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn step(id: &str, tool: &str, detail: &str) -> SessionEvent {
        SessionEvent::Step { id: id.into(), tool: tool.into(), detail: detail.into() }
    }

    #[test]
    fn translates_turns() {
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-command.jsonl"));
        assert!(matches!(&events[0], SessionEvent::Started { id } if super::super::valid_id(id)));
        assert_eq!(
            events[1..],
            [
                SessionEvent::Text("\n\nVoy a mirar".into()),
                step("item_2", "Bash", "/bin/sh -lc 'ls /nada'"),
                SessionEvent::StepEnded { id: "item_2".into(), failed: true },
                SessionEvent::Text("\n\nrespuesta a cmd:ls_/nada".into()),
                SessionEvent::TurnEnded { cost_usd: 0., error: None },
            ]
        );
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-patch.jsonl"));
        assert_eq!(
            events[1..3],
            [
                step("item_1", "Edit", "/worktree/nuevo.txt"),
                SessionEvent::StepEnded { id: "item_1".into(), failed: false },
            ]
        );
    }

    #[test]
    fn steps_start_once_and_text_is_clean() {
        let events = replay(
            r#"{"type":"item.completed","item":{"id":"i","type":"web_search","query":"q"}}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"a"}}
{"type":"thread.started","thread_id":"t"}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"b"}}
{"type":"item.completed","item":{"id":"k","type":"reasoning","text":"pienso"}}
{"type":"item.completed","item":{"id":"l","type":"agent_message","text":"ho\u202ela"}}"#,
        );
        assert_eq!(
            events,
            [
                step("i", "WebSearch", "q"),
                SessionEvent::StepEnded { id: "i".into(), failed: false },
                step("j", "Bash", "a"),
                SessionEvent::Started { id: "t".into() },
                step("j", "Bash", "b"),
                SessionEvent::Text("\n\nho⟨U+202E⟩la".into()),
            ]
        );
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let codex = Codex::default();
        assert!(codex.lost(include_str!("../../tests/fixtures/sessions/codex/lost.txt")));
        assert!(codex.lost(
            "Error: thread/resume: thread/resume failed: failed to read thread: thread-store \
             internal error: failed to read session metadata /x.jsonl: rollout at /x.jsonl is \
             empty (code -32603)"
        ));
        let limit = replay(include_str!("../../tests/fixtures/sessions/codex/usage-limit.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(limit), .. }) = limit.last() else {
            panic!("{limit:?}");
        };
        assert!(limit.contains("usage limit"));
        for other in [
            limit,
            "unexpected status 401 Unauthorized: fallo 401, url: http://127.0.0.1/v1/responses",
            "stream disconnected before completion: error sending request",
        ] {
            assert!(!codex.lost(other), "{other}");
        }
    }
}
