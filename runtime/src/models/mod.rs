use anyhow::{Result, ensure};
use serde_json::{Value, json};
use stardust_core::{Backend, Engine, Problem, protocol::ModelInfo, valid_effort};

use crate::{
    Tools,
    engines::{self, Launch},
    query::ask,
    text,
};

mod antigravity;
mod claude;
mod codex;
mod opencode;

const MAX_MODELS: usize = 500;

pub async fn list(backend: Backend) -> Result<Vec<ModelInfo>> {
    list_with(&Tools::detect()?, backend).await
}

pub async fn list_with(tools: &Tools, backend: Backend) -> Result<Vec<ModelInfo>> {
    let output = match prepare(tools, backend)? {
        Some(launch) => ask(tools, backend, launch, |_| false).await?,
        None => String::new(),
    };
    let mut models = match backend {
        Backend::Claude => claude::known(),
        Backend::Codex => codex::read(&output)?,
        Backend::Opencode => {
            let usable = engines::key_providers(tools)?;
            let mut models = opencode::read(&output)?;
            models.retain(|m| m.name.split_once('/').is_some_and(|(p, _)| usable.contains(p)));
            models
        }
        Backend::Antigravity => antigravity::read(&output),
    };
    models.retain(|m| m.name.is_empty() || Engine::new(backend, Some(&m.name)).valid());
    models.truncate(MAX_MODELS);
    for model in &mut models {
        model.label = text::one_line(&model.label, 80);
        model.efforts.retain(|effort| valid_effort(effort));
        model.default_effort.take_if(|effort| !model.efforts.contains(effort));
    }
    ensure!(!models.is_empty(), Problem::NoModels { tool: backend });
    Ok(models)
}

fn prepare(tools: &Tools, backend: Backend) -> Result<Option<Launch>> {
    let args = |args: &[&str]| args.iter().map(|&arg| arg.into()).collect();
    let engine = Engine::new(backend, None);
    Ok(Some(match backend {
        Backend::Claude => return Ok(None),
        Backend::Codex => {
            let launch = engines::launch(
                tools,
                &engine,
                stardust_core::PermissionMode::Sandbox,
                "",
                "",
            )?;
            Launch { args: args(&["debug", "models"]), ..launch }
        }
        Backend::Antigravity => {
            let launch = engines::launch(
                tools,
                &engine,
                stardust_core::PermissionMode::Sandbox,
                "",
                "",
            )?;
            Launch { args: args(&["models"]), ..launch }
        }
        Backend::Opencode => {
            engines::check_session(tools, backend)?;
            Launch {
                script: Some(opencode::LIST),
                files: vec![(
                    ".local/share/opencode/auth.json",
                    Value::Object(
                        engines::key_providers(tools)?
                            .into_iter()
                            .map(|provider| (provider, json!({ "type": "api", "key": "-" })))
                            .collect(),
                    )
                    .to_string()
                    .into_bytes(),
                )],
                env: vec![("OPENCODE_DISABLE_AUTOUPDATE", "1".into())],
                ..Launch::default()
            }
        }
    }))
}

fn family(label: &str) -> String {
    let words = label.split(|c: char| !c.is_alphanumeric() && c != '.');
    let words = words.filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()));
    words.collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
fn shown(models: &[ModelInfo]) -> Vec<String> {
    let mark = |m: &ModelInfo| format!("{}{}", if m.older { "-" } else { "" }, m.label);
    models.iter().map(mark).collect()
}
