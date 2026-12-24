//! Las herramientas de agente. Cada una traduce su flujo JSON a lo mismo: log legible, pasos,
//! consumo y un resultado. Nada de lo que escriben es de confianza.

use std::{collections::HashSet, ffi::OsString, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use stardust_core::{Backend, Engine, StepStatus};

use crate::{run::RunEvent, sandbox::Tools, text};

mod claude;

/// El daemon guarda los pasos en memoria; los siguientes solo aparecen en el log.
const MAX_STEPS: usize = 2000;
const MAX_RESULT_LINES: usize = 40;

/// Lo que sabe el agente del sitio donde trabaja.
const PLACE: &str = "Trabajas en un worktree aislado de Stardust. El directorio .git es de solo \
                     lectura: no hagas commits ni cambies de rama; Stardust guarda tus cambios al \
                     terminar.";

/// Lo necesario para lanzar una herramienta dentro del sandbox.
pub struct Launch {
    pub args: Vec<String>,
    /// Entrada estándar completa.
    pub input: String,
    /// Copia mínima de la sesión: ruta relativa a `$HOME` y contenido.
    pub session: (&'static str, Vec<u8>),
    pub env: Vec<(&'static str, OsString)>,
}

/// Prepara la herramienta. Falla con un motivo comprensible si no hay sesión.
pub fn launch(tools: &Tools, engine: &Engine, prompt: &str) -> Result<Launch> {
    let program = tools.program(engine.backend);
    ensure!(program.path.exists(), "{} no está instalado", engine.backend.label());
    let model = engine.model.as_deref();
    match engine.backend {
        Backend::Claude => claude::launch(&program.session, &tools.home, model, prompt),
        other => bail!("{} aún no está disponible", other.label()),
    }
}

/// Lee un fichero de sesión en JSON. Los errores nunca citan su contenido.
fn read_session(path: &Path, missing: &str) -> Result<Value> {
    let raw = std::fs::read(path)
        .ok()
        .with_context(|| format!("no hay sesión en {}: {missing}", path.display()))?;
    serde_json::from_slice(&raw)
        .ok()
        .with_context(|| format!("la sesión guardada en {} está dañada", path.display()))
}

/// Lo que se va sabiendo de una ejecución.
#[derive(Default)]
struct Progress {
    log: String,
    events: Vec<RunEvent>,
    open: HashSet<String>,
    steps: usize,
    /// Texto final del agente o motivo del fallo.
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

/// Qué hace una herramienta con cada evento suyo.
trait Parser: Send {
    fn event(&mut self, event: &Value, progress: &mut Progress);
}

/// Interpreta la salida de una herramienta.
pub struct Stream {
    backend: Backend,
    parser: Box<dyn Parser>,
    progress: Progress,
}

impl Stream {
    pub fn new(backend: Backend) -> Self {
        let parser: Box<dyn Parser> = match backend {
            _ => Box::new(claude::Events::default()),
        };
        Self { backend, parser, progress: Progress::default() }
    }

    /// Procesa una línea y devuelve texto legible y cambios.
    pub fn line(&mut self, line: &[u8]) -> (String, Vec<RunEvent>) {
        match serde_json::from_slice::<Value>(line) {
            Ok(event) => self.parser.event(&event, &mut self.progress),
            // Errores que se imprimen como texto antes de empezar.
            Err(_) if !line.trim_ascii().is_empty() => {
                self.progress.say(&String::from_utf8_lossy(line));
            }
            Err(_) => {}
        }
        (std::mem::take(&mut self.progress.log), std::mem::take(&mut self.progress.events))
    }

    /// Veredicto final, con el código de salida y las últimas líneas del log.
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

/// Frase para los fallos habituales. El texto lo controla el agente: solo sirve para orientar.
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
    } else if code("429") || has(&["usage limit", "rate limit", "quota", "resource_exhausted"]) {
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
        format!("la sesión de {name} falta o ha caducado: ábrelo en una terminal y reintenta: ")
    } else {
        String::new()
    }
}

/// Lo más descriptivo de los argumentos de una herramienta.
fn detail(input: &Value) -> String {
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
