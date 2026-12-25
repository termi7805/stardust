use std::collections::HashSet;

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Backend, Problem, protocol::ModelInfo};

use super::family;
use crate::problem::Because;

pub fn read(output: &str) -> Result<Vec<ModelInfo>> {
    let all: Value =
        serde_json::from_str(output).because(Problem::UnreadableModels { tool: Backend::Codex })?;
    let mut all = all["models"].as_array().cloned().unwrap_or_default();
    all.retain(|model| model["visibility"] == "list");
    all.sort_by_key(|model| model["priority"].as_i64().unwrap_or(i64::MAX));
    let mut seen = HashSet::new();
    let models = all.iter().filter_map(|model| {
        let name = model["slug"].as_str()?;
        let label = model["display_name"].as_str().unwrap_or(name);
        let older = !model["upgrade"].is_null() || !seen.insert(family(label));
        Some(ModelInfo {
            efforts: efforts(model),
            default_effort: model["default_reasoning_level"].as_str().map(Into::into),
            ..ModelInfo::new(name, label, older)
        })
    });
    Ok(models.collect())
}

fn efforts(model: &Value) -> Vec<String> {
    let levels = model["supported_reasoning_levels"].as_array().into_iter().flatten();
    levels.filter_map(|level| level["effort"].as_str().map(Into::into)).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{super::shown, *};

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
        let models = read(&all.to_string()).unwrap();
        assert_eq!(shown(&models), ["GPT-6.3-Astra", "GPT-6.1 Terra", "-GPT-6-Astra", "-GPT-5.5"]);
        assert!(read("no es JSON").is_err());
    }

    #[test]
    fn codex_models_carry_their_efforts() {
        let output = include_str!("../../tests/fixtures/models/codex/debug-models.json");
        let models = read(output).unwrap();
        let shown = models.iter().map(|m| (&*m.name, m.efforts.join(" "), &m.default_effort));
        let some = |effort: &str| Some(effort.to_owned());
        assert_eq!(
            shown.collect::<Vec<_>>(),
            [
                (
                    "gpt-6.3-astra",
                    "low medium high xhigh max ultra persistent".into(),
                    &some("low")
                ),
                ("gpt-6-luna", "low medium high xhigh max".into(), &some("medium")),
                ("gpt-5.5", "low medium high xhigh".into(), &some("medium")),
            ]
        );
    }

    #[test]
    fn unexpected_efforts_are_an_empty_list() {
        for levels in [Value::Null, json!("high"), json!({ "high": {} }), json!([1, "low", {}])] {
            let all = json!({ "models": [{ "slug": "a", "visibility": "list",
                "supported_reasoning_levels": levels, "default_reasoning_level": 3 }] });
            let models = read(&all.to_string()).unwrap();
            assert_eq!((models[0].efforts.len(), &models[0].default_effort), (0, &None));
        }
        let old = read(r#"{"models":[{"slug":"a","visibility":"list"}]}"#).unwrap();
        assert!(old[0].efforts.is_empty() && old[0].default_effort.is_none());
    }
}
