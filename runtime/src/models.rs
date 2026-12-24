//! Qué modelos ofrece cada herramienta con la cuenta de la persona. Se lo dice ella misma, en su
//! sandbox y sin gastar cuota.

use std::{
    collections::HashSet,
    ffi::OsString,
    process::Stdio,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use stardust_core::{Backend, Engine, protocol::ModelInfo};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};

use crate::{
    Tools,
    engines::{self, Launch},
    run::describe_exit,
    sandbox::{Quota, Sandbox},
    text,
};

const LIMIT: Duration = Duration::from_secs(25);
const QUOTA: Quota = Quota { memory_mb: 2048, max_tasks: 256, timeout_secs: LIMIT.as_secs() };
/// Codex y OpenCode cuentan mucho más que el nombre de cada modelo.
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
const MAX_MODELS: usize = 500;

pub async fn list(backend: Backend) -> Result<Vec<ModelInfo>> {
    list_with(&Tools::detect()?, backend).await
}

/// Como [`list`], con los programas indicados.
pub async fn list_with(tools: &Tools, backend: Backend) -> Result<Vec<ModelInfo>> {
    let name = backend.label();
    let launch = prepare(tools, backend)?;
    let path = tools.program(backend).path.canonicalize()?;
    // La unidad de una lectura anterior puede tardar en desaparecer.
    static READS: AtomicU32 = AtomicU32::new(0);
    let number = READS.fetch_add(1, Ordering::Relaxed);
    let unit = format!("modelos-{}-{number}", std::process::id());
    let mut sandbox = Sandbox::new(tools, &unit, QUOTA)?;
    sandbox.developer()?;
    sandbox.agent(&path, &launch)?;
    sandbox.args(["--chdir".as_ref(), tools.home.as_os_str()]);
    let program: Vec<OsString> =
        [path.into()].into_iter().chain(launch.args.into_iter().map(Into::into)).collect();
    let mut running =
        sandbox.spawn(&program, Stdio::null(), Stdio::piped(), Stdio::piped()).await?;
    let stdout = running.child.stdout.take().expect("stdout es una tubería");
    let stderr = running.child.stderr.take().expect("stderr es una tubería");
    let result = timeout(LIMIT, async {
        let (output, errors) = tokio::join!(read(stdout), read(stderr));
        let errors = errors?;
        let reason = errors.lines().rfind(|line| !line.trim().is_empty()).unwrap_or_default();
        let reason = text::one_line(reason, 300);
        let code = running.wait().await.with_context(|| reason.clone())?;
        anyhow::Ok((output?, reason, code))
    })
    .await;
    running.finish().await?;
    let (output, reason, code) = result
        .ok()
        .with_context(|| format!("{name} no ha dado su lista de modelos a tiempo"))??;
    if code != Some(0) {
        bail!("{name} no ha dado su lista de modelos: terminó {} {reason}", describe_exit(code));
    }
    let mut models = match backend {
        Backend::Codex => codex(&output)?,
        Backend::Opencode => {
            // Sin cuenta también ofrece los gratuitos de su servicio, que una sesión no puede usar.
            let usable = engines::key_providers(tools)?;
            let mut models = opencode(&output)?;
            models.retain(|m| m.name.split_once('/').is_some_and(|(p, _)| usable.contains(p)));
            models
        }
        _ => antigravity(&output),
    };
    // Los nombres acaban como argumento, y nada de esto es de confianza.
    models.retain(|m| Engine { backend, model: Some(m.name.clone()) }.valid());
    models.truncate(MAX_MODELS);
    for model in &mut models {
        model.label = text::one_line(&model.label, 80);
    }
    ensure!(!models.is_empty(), "{name} no ofrece ningún modelo");
    Ok(models)
}

/// Lo leído hasta el final, que no puede pasar de `MAX_OUTPUT`.
async fn read(from: impl AsyncRead + Unpin) -> Result<String> {
    let mut bytes = vec![];
    from.take(MAX_OUTPUT).read_to_end(&mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn prepare(tools: &Tools, backend: Backend) -> Result<Launch> {
    engines::check_session(tools, backend)?;
    let args = |args: &[&str]| args.iter().map(|&arg| arg.into()).collect();
    let engine = Engine { backend, model: None };
    Ok(match backend {
        Backend::Claude => bail!("Claude Code no da su lista de modelos"),
        Backend::Codex => {
            Launch { args: args(&["debug", "models"]), ..engines::launch(tools, &engine, "")? }
        }
        Backend::Antigravity => {
            Launch { args: args(&["models"]), ..engines::launch(tools, &engine, "")? }
        }
        Backend::Opencode => Launch {
            args: args(&["models", "--verbose"]),
            input: String::new(),
            // Solo mira de qué proveedores hay clave: no necesita las de verdad.
            session: (
                ".local/share/opencode/auth.json",
                Value::Object(
                    engines::key_providers(tools)?
                        .into_iter()
                        .map(|provider| (provider, json!({ "type": "api", "key": "-" })))
                        .collect(),
                )
                .to_string()
                .into_bytes(),
            ),
            env: vec![("OPENCODE_DISABLE_AUTOUPDATE", "1".into())],
            long_lived_key: false,
        },
    })
}

/// El nombre sin la versión: lo que comparten las versiones de un mismo modelo.
fn family(label: &str) -> String {
    let words = label.split(|c: char| !c.is_alphanumeric() && c != '.');
    let words = words.filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()));
    words.collect::<Vec<_>>().join(" ").to_lowercase()
}

/// `codex debug models`. Son anteriores los que tienen sustituto o una versión más reciente.
fn codex(output: &str) -> Result<Vec<ModelInfo>> {
    let all: Value = serde_json::from_str(output).context("la lista de Codex no se entiende")?;
    let mut all = all["models"].as_array().cloned().unwrap_or_default();
    all.retain(|model| model["visibility"] == "list");
    all.sort_by_key(|model| model["priority"].as_i64().unwrap_or(i64::MAX));
    let mut seen = HashSet::new();
    let models = all.iter().filter_map(|model| {
        let name = model["slug"].as_str()?;
        let label = model["display_name"].as_str().unwrap_or(name);
        let older = !model["upgrade"].is_null() || !seen.insert(family(label));
        Some(ModelInfo { name: name.into(), label: label.into(), older })
    });
    Ok(models.collect())
}

/// `opencode models --verbose`: el nombre de cada modelo y, debajo, su ficha en JSON. A la vista
/// queda el más reciente de cada familia, si no se ha quedado atrás: hay proveedores con cien.
fn opencode(output: &str) -> Result<Vec<ModelInfo>> {
    let mut found: Vec<(String, Value)> = vec![];
    let mut rest = output;
    while let Some(at) = rest.find('{') {
        let name = rest[..at].trim().lines().last().unwrap_or_default().to_owned();
        let mut cards = serde_json::Deserializer::from_str(&rest[at..]).into_iter::<Value>();
        let card = cards.next().context("lista vacía")?;
        found.push((name, card.context("la lista de OpenCode no se entiende")?));
        rest = &rest[at + cards.byte_offset()..];
    }
    // Un agente necesita herramientas y texto.
    let able = |card: &Value| {
        card["capabilities"]["toolcall"] != false && card["capabilities"]["output"]["text"] != false
    };
    found.retain(|(_, card)| able(card) && card["status"] != "deprecated");
    let text = |card: &Value, key: &str| card[key].as_str().unwrap_or_default().to_owned();
    let provider = |card: &Value| text(card, "providerID");
    let label = |name: &str, card: &Value| match card["name"].as_str() {
        Some(label) => label.to_owned(),
        None => name.to_owned(),
    };
    // De lo más reciente a lo más antiguo. Del mismo día, primero el nombre sin apellidos.
    found.sort_by_cached_key(|(name, card)| {
        let date = std::cmp::Reverse(text(card, "release_date"));
        (provider(card), date, label(name, card).len(), name.clone())
    });
    let (mut seen, mut current, mut newest) = (HashSet::new(), String::new(), None);
    let models = found.iter().map(|(name, card)| {
        let (provider, date) = (provider(card), months(&text(card, "release_date")));
        if current != provider {
            (current, newest) = (provider.clone(), date);
        }
        let behind = newest.zip(date).is_some_and(|(newest, date)| newest - date > 6);
        let label = label(name, card);
        let family = card["family"].as_str().map_or_else(|| family(&label), Into::into);
        let older = !seen.insert((provider, family)) || behind;
        ModelInfo { name: name.clone(), label, older }
    });
    Ok(models.collect())
}

/// Meses de una fecha `AAAA-MM-DD`.
fn months(date: &str) -> Option<i32> {
    let mut parts = date.split('-').map(|part| part.parse::<i32>().ok());
    Some(parts.next()?? * 12 + parts.next()??)
}

/// `agy models`: el nombre, un tabulador y cómo se llama.
fn antigravity(output: &str) -> Vec<ModelInfo> {
    let models = output.lines().filter_map(|line| line.split_once('\t'));
    let models = models.map(|(name, label)| {
        let (name, label) = (name.trim(), label.trim());
        ModelInfo { name: name.into(), label: versioned(name, label), older: false }
    });
    models.collect()
}

/// `Gemini Neon` no dice su versión, pero su nombre, `gemini-4-neon`, sí.
fn versioned(name: &str, label: &str) -> String {
    let version = name.split('-').skip(1).take_while(|w| w.bytes().all(|b| b.is_ascii_digit()));
    let version = version.collect::<Vec<_>>().join(".");
    match label.split_once(' ') {
        Some((first, rest))
            if !version.is_empty() && !label.contains(|c: char| c.is_ascii_digit()) =>
        {
            format!("{first} {version} {rest}")
        }
        _ => label.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(models: &[ModelInfo]) -> Vec<String> {
        let mark = |m: &ModelInfo| format!("{}{}", if m.older { "-" } else { "" }, m.label);
        models.iter().map(mark).collect()
    }

    #[test]
    fn codex_keeps_the_latest_of_each_family_in_view() {
        let model = |slug: &str, label: &str, priority: i32, visibility: &str, upgrade: Value| {
            json!({ "slug": slug, "display_name": label, "priority": priority,
                "visibility": visibility, "upgrade": upgrade })
        };
        let all = json!({ "models": [
            model("gpt-6-astra", "GPT-6-Astra", 6, "list", Value::Null),
            model("gpt-6.3-astra", "GPT-6.3-Astra", 1, "list", Value::Null),
            model("gpt-6.1-terra", "GPT-6.1 Terra", 4, "list", Value::Null),
            model("oculto", "Oculto", 2, "hide", Value::Null),
            model("gpt-5.5", "GPT-5.5", 14, "list", json!({ "model": "gpt-6-sol" })),
        ]});
        let models = codex(&all.to_string()).unwrap();
        assert_eq!(shown(&models), ["GPT-6.3-Astra", "GPT-6.1 Terra", "-GPT-6-Astra", "-GPT-5.5"]);
        assert!(codex("no es JSON").is_err());
    }

    #[test]
    fn opencode_sorts_by_provider_and_date() {
        let card = |id: &str, label: &str, family: &str, date: &str, tools: bool| {
            let provider = id.split('/').next().unwrap();
            let card = json!({ "name": label, "providerID": provider, "family": family,
                "release_date": date, "status": "active",
                "capabilities": { "toolcall": tools, "output": { "text": true } } });
            format!("{id}\n{}\n", serde_json::to_string_pretty(&card).unwrap())
        };
        let output = [
            card("uno/sol-6-fast", "Sol 6 Fast", "sol", "2026-09-22", true),
            card("uno/sol-6", "Sol 6", "sol", "2026-09-22", true),
            card("uno/sol-5", "Sol 5", "sol", "2026-07-09", true),
            card("uno/mini-5", "Mini 5", "mini", "2025-08-07", true),
            card("uno/imagen", "Imagen", "imagen", "2026-10-01", false),
            card("dos/otro-1", "Otro 1", "sol", "2024-01-01", true),
        ];
        let models = opencode(&output.concat()).unwrap();
        assert_eq!(shown(&models), ["Otro 1", "Sol 6", "-Sol 6 Fast", "-Sol 5", "-Mini 5"]);
        assert_eq!(models[1].name, "uno/sol-6");
        assert!(opencode("uno/roto\n{\"name\": ").is_err());
    }

    #[test]
    fn antigravity_names_carry_their_version() {
        let output = "Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\n\
                      gemini-helium-low\tGemini Helium (Low)\n\
                      claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n";
        let models = antigravity(output);
        let labels = ["Gemini 4 Neon (High)", "Gemini Helium (Low)", "Claude Opus 5.5 (Low)"];
        assert_eq!(shown(&models), labels);
        assert_eq!(models[0].name, "gemini-4-neon-high");
    }
}
