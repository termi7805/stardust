use std::{collections::HashSet, ffi::OsString, path::Path};

use anyhow::{Result, ensure};
use serde_json::Value;
use stardust_core::{Backend, Engine, Failure, Problem, Spent};

use crate::{
    accounts::{self, Account, Mount},
    acp,
    run::RunEvent,
    sandbox::Tools,
    text,
};

pub(crate) use claude::tokens as claude_tokens;
pub(crate) use codex::tokens as codex_tokens;
pub(crate) use opencode::tokens as opencode_tokens;

mod antigravity;
mod claude;
mod codex;
mod opencode;

const MAX_STEPS: usize = 2000;
const MAX_RESULT_LINES: usize = 40;

pub(crate) const ISOLATED: &str = "Trabajas en un worktree aislado de Stardust. El directorio .git es de solo \
                     lectura: no hagas commits ni cambies de rama; Stardust guarda tus cambios al \
                     terminar.";

#[derive(Default)]
pub struct Launch {
    pub script: Option<&'static str>,
    pub args: Vec<String>,
    pub input: String,
    pub account: Option<Mount>,
    pub files: Vec<(&'static str, Vec<u8>)>,
    pub env: Vec<(&'static str, OsString)>,
    pub long_lived_key: bool,
    pub(crate) acp: Option<acp::Client>,
}

pub fn launch(tools: &Tools, engine: &Engine, place: &str, prompt: &str) -> Result<Launch> {
    installed(tools, engine.backend)?;
    match engine.backend {
        Backend::Claude => claude::launch(tools, engine, place, prompt),
        Backend::Codex => codex::launch(tools, engine, place, prompt),
        Backend::Opencode => opencode::launch(&tools.opencode_keys, engine, place, prompt),
        Backend::Antigravity => antigravity::launch(tools, engine, place, prompt),
    }
}

pub fn check(tools: &Tools, backend: Backend) -> Result<()> {
    if backend == Backend::Opencode {
        installed(tools, backend)?;
        opencode::providers(&tools.opencode_keys)?;
    } else {
        launch(tools, &Engine::new(backend, None), "", "")?;
    }
    Ok(())
}

pub fn check_session(tools: &Tools, backend: Backend) -> Result<()> {
    check(tools, backend)?;
    if backend == Backend::Opencode {
        ensure!(!key_providers(tools)?.is_empty(), Problem::OpencodeNeedsKey);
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
    ensure!(tools.program(backend).path.exists(), Problem::NotInstalled { tool: backend });
    Ok(())
}

pub(crate) fn in_checkout(trees: &Path) -> String {
    format!(
        "Trabajas directamente en la carpeta y en la rama del usuario, donde puede haber cambios \
         suyos sin confirmar: no los descartes ni los reescribas. Haz commits o cambia de rama \
         solo si te lo pide. Trabaja aquí salvo que la tarea necesite un worktree aparte o te lo \
         pida; en ese caso créalo tú con git worktree add en {}/<nombre>, el único sitio fuera de \
         esta carpeta donde puedes escribir. La configuración y los hooks de git son de solo \
         lectura.",
        trees.display()
    )
}

pub(crate) fn with_place(place: &str, prompt: &str) -> String {
    format!("{place}\n\n{prompt}")
}

pub(crate) fn rejects_session(tool: Backend, error: &str) -> bool {
    matches!(explain(tool, error), Some(Problem::SessionExpired { .. }))
}

pub(crate) fn rejects_model(tool: Backend, error: &Failure) -> bool {
    let unusable = |problem: &Problem| {
        matches!(
            problem,
            Problem::ModelNeedsProvider
                | Problem::SeveralProviders
                | Problem::NoProviderKey { .. }
                | Problem::OpencodeAccountOnly { .. }
        )
    };
    let raw = error.raw().to_lowercase();
    let effort = raw.contains("variant unavailable")
        || raw.contains("effort") && (raw.contains("support") || raw.contains("invalid value"));
    let unknown = matches!(explain(tool, &raw), Some(Problem::UnknownModel { .. }));
    error.has(unusable) || unknown || effort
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

    fn speak(&mut self, text: &str) {
        self.say(text);
        let text = text::reveal(text.trim());
        if !text.is_empty() {
            self.events.push(RunEvent::Text(text));
        }
    }

    fn model(&mut self, model: &Value) {
        if let Some(model) = model.as_str() {
            let model = text::one_line(model, 100);
            self.say(&format!("modelo: {model}"));
            self.events.push(RunEvent::Model(model));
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
            self.events.push(RunEvent::StepEnded { id, failed });
        }
    }

    fn spent(&mut self, tokens: Option<u64>, cost_usd: Option<f64>) {
        self.events.push(RunEvent::Spent(Spent { tokens, cost_usd }));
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
        let failed = result.is_err();
        self.events.extend(self.open.drain().map(|id| RunEvent::StepEnded { id, failed }));
        self.result = Some(result);
    }
}

trait Parser: Send {
    fn event(&mut self, event: &Value, progress: &mut Progress);

    fn reply(&mut self) -> String {
        String::new()
    }

    fn listening(&self) -> bool {
        false
    }
}

pub struct Stream {
    backend: Backend,
    parser: Box<dyn Parser>,
    progress: Progress,
}

impl Stream {
    pub(crate) fn new(backend: Backend, acp: Option<acp::Client>) -> Self {
        let parser: Box<dyn Parser> = match backend {
            Backend::Claude => Box::new(claude::Events::default()),
            Backend::Codex => Box::new(codex::Events::default()),
            Backend::Opencode => Box::new(opencode::Events::default()),
            Backend::Antigravity => Box::new(antigravity::Events::new(acp)),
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

    pub fn reply(&mut self) -> String {
        self.parser.reply()
    }

    pub fn listening(&self) -> bool {
        self.parser.listening()
    }

    pub fn outcome(self, code: Option<i32>, tail: &str) -> Result<String> {
        let tool = self.backend;
        let failed = |raw: &str, problem: Failure| match explain(tool, raw) {
            Some(cause) => Err(problem.under(cause).into()),
            None => Err(problem.into()),
        };
        match self.progress.result {
            Some(Ok(text)) if code == Some(0) => Ok(text),
            Some(Err(error)) => failed(&error, Failure::other(error.as_str())),
            result => {
                let (silent, tail) = (result.is_none(), tail.to_owned());
                failed(&tail, Problem::ToolEnded { tool, code, silent, tail: tail.clone() }.into())
            }
        }
    }
}

pub(crate) fn limited(tool: Backend, error: Failure) -> Failure {
    let limit = Problem::UsageLimit { tool };
    if !error.is_limit() && explain(tool, &error.raw()).as_ref() == Some(&limit) {
        error.under(limit)
    } else {
        error
    }
}

fn explain(tool: Backend, error: &str) -> Option<Problem> {
    let error = error.to_lowercase();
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
        Some(Problem::UnknownModel { tool })
    } else if code("429")
        || has(&[
            "usage limit",
            "hit your limit",
            "rate limit",
            "out of credits",
            "quota",
            "resource_exhausted",
        ])
    {
        Some(Problem::UsageLimit { tool })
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
        Some(Problem::SessionExpired { tool })
    } else {
        None
    }
}

pub(crate) fn detail(input: &Value) -> String {
    if let (Some(role), Some(prompt)) = (input["Role"].as_str(), input["Prompt"].as_str()) {
        return text::one_line(&format!("{role}: {prompt}"), 200);
    }
    let keys = [
        "command",
        "CommandLine",
        "file_path",
        "filePath",
        "path",
        "Path",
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

pub(crate) fn usd(value: &Value) -> Option<f64> {
    value.as_f64().filter(|cost| cost.is_finite()).map(|cost| cost.max(0.))
}

fn sum(usage: &Value, keys: &[&str]) -> u64 {
    keys.iter().filter_map(|key| usage[key].as_u64()).fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usage_limit_is_told_apart_however_the_agent_says_it() {
        let tool = Backend::Codex;
        for raw in [
            "You've hit your usage limit.",
            "You've hit your limit · resets 3pm",
            "Request rejected (429)",
            "rate limit reached",
            "Your workspace is out of credits",
            "You have exhausted your quota on this model.",
            "RESOURCE_EXHAUSTED",
        ] {
            let limited = limited(tool, Failure::other(raw));
            assert!(limited.is_limit(), "{raw}");
            assert_eq!(super::limited(tool, limited.clone()), limited);
        }
        for raw in ["fetch failed", "puerto 4290 ocupado", "not logged in"] {
            assert_eq!(limited(tool, Failure::other(raw)), Failure::other(raw));
        }
    }

    pub fn replay(
        backend: Backend,
        lines: &str,
        code: Option<i32>,
    ) -> (Result<String>, String, Vec<RunEvent>) {
        replay_in(Stream::new(backend, None), lines, code)
    }

    pub fn replay_in(
        mut stream: Stream,
        lines: &str,
        code: Option<i32>,
    ) -> (Result<String>, String, Vec<RunEvent>) {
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
            RunEvent::StepEnded { failed: false, .. } => Some("ok".into()),
            RunEvent::StepEnded { .. } => Some("mal".into()),
            _ => None,
        };
        events.iter().filter_map(step).collect()
    }
}
