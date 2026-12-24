use std::{collections::HashSet, ffi::OsString, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use stardust_core::{Backend, Engine, StepStatus};

use crate::{
    accounts::{self, Account, Mount},
    run::RunEvent,
    sandbox::Tools,
    text,
};

mod antigravity;
mod claude;
mod codex;
mod opencode;

const MAX_STEPS: usize = 2000;
const MAX_RESULT_LINES: usize = 40;

const PLACE: &str = "Trabajas en un worktree aislado de Stardust. El directorio .git es de solo \
                     lectura: no hagas commits ni cambies de rama; Stardust guarda tus cambios al \
                     terminar.";

#[derive(Default)]
pub struct Launch {
    pub args: Vec<String>,
    pub input: String,
    pub account: Option<Mount>,
    pub files: Vec<(&'static str, Vec<u8>)>,
    pub env: Vec<(&'static str, OsString)>,
    pub long_lived_key: bool,
}

pub fn launch(tools: &Tools, engine: &Engine, prompt: &str) -> Result<Launch> {
    installed(tools, engine.backend)?;
    let model = engine.model.as_deref();
    match engine.backend {
        Backend::Claude => claude::launch(tools, model, prompt),
        Backend::Codex => codex::launch(tools, model, prompt),
        Backend::Opencode => opencode::launch(&tools.opencode_keys, model, prompt),
        Backend::Antigravity => antigravity::launch(tools, model, prompt),
    }
}

pub fn check(tools: &Tools, backend: Backend) -> Result<()> {
    if backend == Backend::Opencode {
        installed(tools, backend)?;
        opencode::providers(&tools.opencode_keys)?;
    } else {
        launch(tools, &Engine { backend, model: None }, "")?;
    }
    Ok(())
}

pub fn check_session(tools: &Tools, backend: Backend) -> Result<()> {
    check(tools, backend)?;
    if backend == Backend::Opencode {
        ensure!(
            !key_providers(tools)?.is_empty(),
            "las sesiones con OpenCode necesitan un proveedor con clave de API: las cuentas \
             conectadas de otra forma solo sirven para jobs"
        );
    }
    Ok(())
}

pub(crate) fn key_providers(tools: &Tools) -> Result<HashSet<String>> {
    installed(tools, Backend::Opencode)?;
    let all = opencode::providers(&tools.opencode_keys)?;
    Ok(all.into_iter().filter(|(_, a)| a["type"] == "api").map(|(provider, _)| provider).collect())
}

fn enter(tools: &Tools, backend: Backend, launch: Launch) -> Result<Launch> {
    let mut launch = launch;
    match accounts::open(tools, backend)? {
        Account::Session(mount) => launch.account = Some(mount),
        Account::Key(variable, key) => {
            launch.env.push((variable, key));
            launch.long_lived_key = true;
        }
    }
    Ok(launch)
}

fn installed(tools: &Tools, backend: Backend) -> Result<()> {
    ensure!(tools.program(backend).path.exists(), "{} no está instalado", backend.label());
    Ok(())
}

pub(crate) fn with_place(prompt: &str) -> String {
    format!("{PLACE}\n\n{prompt}")
}

fn read_session(path: &Path, missing: &str) -> Result<Value> {
    let raw = std::fs::read(path).ok().with_context(|| missing.to_owned())?;
    serde_json::from_slice(&raw)
        .ok()
        .with_context(|| format!("la sesión guardada en {} está dañada", path.display()))
}

#[derive(Default)]
struct Progress {
    log: String,
    events: Vec<RunEvent>,
    open: HashSet<String>,
    steps: usize,
    result: Option<Result<String, String>>,
}

impl Progress {
    fn say(&mut self, text: &str) {
        self.log.push_str(text);
        self.log.push('\n');
    }

    fn model(&mut self, model: &Value) {
        if let Some(model) = model.as_str() {
            self.say(&format!("modelo: {}", text::one_line(model, 100)));
        }
    }

    fn is_open(&self, id: &str) -> bool {
        self.open.contains(&text::one_line(id, 100))
    }

    fn start(&mut self, id: &str, tool: &str, input: &Value) {
        let (id, tool) = (text::one_line(id, 100), text::one_line(tool, 100));
        let detail = detail(input);
        self.say(&format!("▶ {tool}: {detail}"));
        if self.steps < MAX_STEPS && self.open.insert(id.clone()) {
            self.steps += 1;
            self.events.push(RunEvent::StepStarted { id, tool, detail });
        }
    }

    fn end(&mut self, id: &str, output: &str, failed: bool) {
        let mut lines = output.lines();
        for line in lines.by_ref().take(MAX_RESULT_LINES) {
            self.say(&format!("  {} {line}", if failed { '✗' } else { '│' }));
        }
        let hidden = lines.count();
        if hidden > 0 {
            self.say(&format!("  │ … {hidden} líneas más"));
        }
        let id = text::one_line(id, 100);
        if self.open.remove(&id) {
            let status = if failed { StepStatus::Failed } else { StepStatus::Ok };
            self.events.push(RunEvent::StepEnded { id, status });
        }
    }

    fn usage(&mut self, tokens: u64, cost_usd: f64) {
        let cost_usd = if cost_usd.is_finite() { cost_usd.max(0.) } else { 0. };
        self.events.push(RunEvent::Usage { tokens, cost_usd });
    }

    fn succeed(&mut self, text: &str) {
        self.finish(Ok(text.trim().to_owned()));
    }

    fn fail(&mut self, error: &str) {
        let error = text::truncate(text::clean(error.trim()), 2000);
        self.say(&format!("✗ {error}"));
        self.finish(Err(error));
    }

    fn finish(&mut self, result: Result<String, String>) {
        let status = if result.is_ok() { StepStatus::Ok } else { StepStatus::Failed };
        self.events.extend(self.open.drain().map(|id| RunEvent::StepEnded { id, status }));
        self.result = Some(result);
    }
}

trait Parser: Send {
    fn event(&mut self, event: &Value, progress: &mut Progress);
}

pub struct Stream {
    backend: Backend,
    parser: Box<dyn Parser>,
    progress: Progress,
}

impl Stream {
    pub fn new(backend: Backend) -> Self {
        let parser: Box<dyn Parser> = match backend {
            Backend::Claude => Box::new(claude::Events::default()),
            Backend::Codex => Box::new(codex::Events::default()),
            Backend::Opencode => Box::new(opencode::Events::default()),
            Backend::Antigravity => Box::new(antigravity::Events::default()),
        };
        Self { backend, parser, progress: Progress::default() }
    }

    pub fn line(&mut self, line: &[u8]) -> (String, Vec<RunEvent>) {
        match serde_json::from_slice::<Value>(line) {
            Ok(event) => self.parser.event(&event, &mut self.progress),
            Err(_) if !line.trim_ascii().is_empty() => {
                self.progress.say(&String::from_utf8_lossy(line));
            }
            Err(_) => {}
        }
        (std::mem::take(&mut self.progress.log), std::mem::take(&mut self.progress.events))
    }

    pub fn outcome(self, code: Option<i32>, tail: &str) -> Result<String> {
        let name = self.backend.label();
        match self.progress.result {
            Some(Ok(text)) if code == Some(0) => Ok(text),
            Some(Err(error)) => bail!("{}{error}", self::explain(self.backend, &error)),
            result => bail!(
                "{}{name} terminó {}{}\n{tail}",
                self::explain(self.backend, tail),
                crate::run::describe_exit(code),
                if result.is_none() { " sin dar un resultado" } else { "" }
            ),
        }
    }
}

fn explain(backend: Backend, error: &str) -> String {
    let (name, error) = (backend.label(), error.to_lowercase());
    let has = |list: &[&str]| list.iter().any(|s| error.contains(s));
    let code = |code: &str| error.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == code);
    if has(&[
        "invalid model",
        "unknown model",
        "model unavailable",
        "model_not_found",
        "issue with the selected model",
        "not recognized as a known model",
        "model is not supported",
    ]) {
        format!("{name} no reconoce el modelo elegido: ")
    } else if code("429")
        || has(&["usage limit", "hit your limit", "rate limit", "quota", "resource_exhausted"])
    {
        format!("{name} ha llegado a su límite de uso: ")
    } else if code("401")
        || has(&[
            "authentication_error",
            "oauth",
            "/login",
            "not logged in",
            "authentication required",
            "authentication failed",
            "unauthenticated",
            "unauthorized",
            "invalid api key",
        ])
    {
        format!(
            "la sesión de {name} falta o ha caducado: vuelve a iniciarla desde Stardust, en el \
             menú de agentes: "
        )
    } else {
        String::new()
    }
}

pub(crate) fn detail(input: &Value) -> String {
    let keys = [
        "command",
        "CommandLine",
        "file_path",
        "filePath",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ];
    match keys.iter().find_map(|key| input[key].as_str()).or(input.as_str()) {
        Some(text) => text::one_line(text, 200),
        None => text::one_line(&input.to_string(), 200),
    }
}

fn sum(usage: &Value, keys: &[&str]) -> u64 {
    keys.iter().filter_map(|key| usage[key].as_u64()).fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn replay(
        backend: Backend,
        lines: &str,
        code: Option<i32>,
    ) -> (Result<String>, String, Vec<RunEvent>) {
        let mut stream = Stream::new(backend);
        let (mut log, mut events) = (String::new(), vec![]);
        for line in lines.lines() {
            let (text, new) = stream.line(line.as_bytes());
            log.push_str(&text);
            events.extend(new);
        }
        (stream.outcome(code, &log), log, events)
    }

    pub fn steps(events: &[RunEvent]) -> Vec<String> {
        let step = |event: &RunEvent| match event {
            RunEvent::StepStarted { tool, .. } => Some(format!("+{tool}")),
            RunEvent::StepEnded { status: StepStatus::Ok, .. } => Some("ok".into()),
            RunEvent::StepEnded { .. } => Some("mal".into()),
            _ => None,
        };
        events.iter().filter_map(step).collect()
    }
}
