//! Sesión interactiva con un agente: un solo proceso, en su sandbox, que recibe un mensaje tras
//! otro. De momento, solo con Claude Code.

use std::{path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use stardust_core::{Backend, Engine};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::{
    engines,
    run::Limits,
    sandbox::{Quota, Running, Sandbox, Tools},
    text::{self, Line, Lines},
};

const MAX_JSON_LINE: usize = 1024 * 1024;
const MAX_ERROR: usize = 2000;
/// Aunque nadie la cierre. La conversación sigue con el siguiente mensaje.
const MAX_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug)]
pub struct SessionRequest {
    /// Da nombre a la unidad de systemd: `[a-z0-9-]`.
    pub name: String,
    pub engine: Engine,
    pub repo: PathBuf,
    pub worktree: PathBuf,
    pub limits: Limits,
}

#[derive(Clone, Debug)]
pub enum Input {
    Message(String),
    /// Corta el turno en curso; la conversación sigue.
    Interrupt,
}

/// Lo que cuenta el agente. El texto llega limpio, pero no es de confianza.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Model(String),
    /// Trozo de respuesta, según se escribe.
    Text(String),
    Step {
        id: String,
        tool: String,
        detail: String,
    },
    StepEnded {
        id: String,
        failed: bool,
    },
    /// El agente espera a la persona. `cost_usd` es el total de la sesión.
    TurnEnded {
        cost_usd: f64,
        error: Option<String>,
    },
}

/// Qué herramientas admiten sesiones.
pub fn supports(backend: Backend) -> bool {
    backend == Backend::Claude
}

/// Mantiene la conversación hasta que se cierre `input`, se cancele o termine el agente. Al volver
/// no queda ningún proceso.
pub async fn run(
    request: SessionRequest,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    run_with(&Tools::detect()?, request, input, events, cancel).await
}

/// Como [`run`], con los programas indicados.
pub async fn run_with(
    tools: &Tools,
    request: SessionRequest,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<SessionEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    if !supports(request.engine.backend) {
        bail!("las sesiones con {} aún no están disponibles", request.engine.backend.label());
    }
    let Limits { memory_mb, max_tasks, .. } = request.limits;
    let quota = Quota { memory_mb, max_tasks, timeout_secs: MAX_LIFE.as_secs() };
    let mut sandbox = Sandbox::new(tools, &request.name, quota)?;
    sandbox.developer()?;
    let mut launch = engines::launch(tools, &request.engine, "")?;
    launch
        .args
        .extend(["--input-format=stream-json", "--include-partial-messages"].map(Into::into));
    let path = tools.program(request.engine.backend).path.canonicalize()?;
    sandbox.agent(&path, &launch)?;
    sandbox.worktree(&request.repo, &request.worktree, true).await?;
    let program: Vec<_> =
        [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect();
    let mut running =
        sandbox.spawn(&program, Stdio::piped(), Stdio::piped(), Stdio::piped()).await?;
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Ok(()),
        result = talk(&mut running, input, &events) => result,
    };
    running.finish().await?;
    result
}

async fn talk(
    running: &mut Running,
    mut input: mpsc::Receiver<Input>,
    events: &mpsc::Sender<SessionEvent>,
) -> Result<()> {
    let mut stdin = running.child.stdin.take().expect("stdin es una tubería");
    let mut stdout = running.child.stdout.take().expect("stdout es una tubería");
    let mut stderr = running.child.stderr.take().expect("stderr es una tubería");

    // Escribe aparte: si el agente no lee, no debe dejar de leerse lo que él escribe.
    let send = async {
        let mut requests = 0;
        while let Some(input) = input.recv().await {
            let message = match input {
                Input::Message(text) => json!({
                    "type": "user",
                    "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
                }),
                Input::Interrupt => {
                    requests += 1;
                    json!({
                        "type": "control_request",
                        "request_id": format!("stardust-{requests}"),
                        "request": { "subtype": "interrupt" },
                    })
                }
            };
            if stdin.write_all(format!("{message}\n").as_bytes()).await.is_err() {
                return; // Ha terminado: el motivo está en su salida.
            }
        }
        // Cerrar la entrada es la forma de despedirse.
        drop(stdin);
    };
    let read = async {
        let mut lines = Lines::new(MAX_JSON_LINE, false);
        let (mut buffer, mut ready) = (vec![0; 32 * 1024], vec![]);
        loop {
            let n = stdout.read(&mut buffer).await?;
            if n == 0 {
                return anyhow::Ok(());
            }
            lines.feed(&buffer[..n], &mut ready);
            for line in ready.drain(..) {
                let Line::Text(line) = line else { continue };
                let Ok(event) = serde_json::from_slice(&line) else { continue };
                for event in parse(&event) {
                    if events.send(event).await.is_err() {
                        return Ok(()); // Nadie escucha: se cierra la sesión.
                    }
                }
            }
        }
    };
    let errors = async {
        let (mut tail, mut buffer) = (vec![], vec![0; 4096]);
        while let Ok(n @ 1..) = stderr.read(&mut buffer).await {
            tail.extend_from_slice(&buffer[..n]);
            tail.drain(..tail.len().saturating_sub(MAX_ERROR));
        }
        String::from_utf8_lossy(&tail).into_owned()
    };
    // Al cerrarse la entrada se sigue leyendo hasta que el agente acaba.
    let output = async { tokio::join!(read, errors) };
    tokio::pin!(send, output);
    let mut closed = false;
    let (result, tail) = loop {
        tokio::select! {
            done = &mut output => break done,
            () = &mut send, if !closed => closed = true,
        }
    };
    result?;
    match running.wait().await? {
        Some(0) => Ok(()),
        code => {
            bail!("Claude Code terminó {}\n{}", crate::run::describe_exit(code), text::clean(&tail))
        }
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
