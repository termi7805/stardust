use std::collections::HashSet;

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Backend, Problem, protocol::ModelInfo};

use super::family;
use crate::problem::Because;

const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const NOT_EFFORTS: [&str; 2] = ["default", "persistent"];
pub const ANSWER: &str = "{\"location\"";
const DAY: i64 = 24 * 60 * 60 * 1000;

#[cfg(unix)]
pub const LIST: &str = r#"case $("$0" --version) in 1.*) exec "$0" models --verbose ;; esac
while names=$("$0" models) && [ -z "$names" ]; do sleep 0.2; done
exec "$0" api model.list --param "location[directory]=$PWD""#;

#[cfg(windows)]
pub const LIST: &str = r#"$exe = $args[0]
$ver = (& $exe --version) | Out-String
if ($ver.Trim().StartsWith('1.')) {
    & $exe models --verbose
    exit $LASTEXITCODE
}
while ([string]::IsNullOrWhiteSpace((& $exe models | Out-String))) {
    Start-Sleep -Milliseconds 200
}
& $exe api model.list --param "location[directory]=$PWD"
exit $LASTEXITCODE"#;

pub fn read(output: &str) -> Result<Vec<ModelInfo>> {
    let mut found: Vec<(String, Value)> = vec![];
    let mut rest = output;
    while let Some(at) = rest.find('{') {
        let name = rest[..at].trim().lines().last().unwrap_or_default().to_owned();
        let mut cards = serde_json::Deserializer::from_str(&rest[at..]).into_iter::<Value>();
        let card = cards.next().because(Problem::UnreadableModels { tool: Backend::Opencode })?;
        let card = card.because(Problem::UnreadableModels { tool: Backend::Opencode })?;
        match card["data"].as_array() {
            Some(cards) => found.extend(cards.iter().filter_map(named)),
            None => found.push((name, card)),
        }
        rest = &rest[at + cards.byte_offset()..];
    }
    found.retain(|(_, card)| {
        able(&card["capabilities"]) && card["status"] != "deprecated" && card["enabled"] != false
    });
    let text = |card: &Value, key: &str| card[key].as_str().unwrap_or_default().to_owned();
    let provider = |card: &Value| text(card, "providerID");
    let label = |name: &str, card: &Value| match card["name"].as_str() {
        Some(label) => label.to_owned(),
        None => name.to_owned(),
    };
    found.sort_by_cached_key(|(name, card)| {
        let date = std::cmp::Reverse(released(card));
        (provider(card), date, label(name, card).len(), name.clone())
    });
    let (mut seen, mut current, mut newest) = (HashSet::new(), String::new(), None);
    let models = found.iter().map(|(name, card)| {
        let (provider, date) = (provider(card), months(&released(card)));
        if current != provider {
            (current, newest) = (provider.clone(), date);
        }
        let behind = newest.zip(date).is_some_and(|(newest, date)| newest - date > 6);
        let label = label(name, card);
        let family = card["family"].as_str().map_or_else(|| family(&label), Into::into);
        let older = !seen.insert((provider, family)) || behind;
        ModelInfo {
            efforts: efforts(card),
            default_effort: card["experimental"]["defaultVariant"].as_str().map(Into::into),
            ..ModelInfo::new(name, label, older)
        }
    });
    Ok(models.collect())
}

fn named(card: &Value) -> Option<(String, Value)> {
    let name = format!("{}/{}", card["providerID"].as_str()?, card["id"].as_str()?);
    Some((name, card.clone()))
}

fn able(capabilities: &Value) -> bool {
    let writes = match &capabilities["output"] {
        Value::Array(kinds) => kinds.iter().any(|kind| kind == "text"),
        output => output["text"] != false,
    };
    writes && capabilities["toolcall"] != false && capabilities["tools"] != false
}

fn efforts(card: &Value) -> Vec<String> {
    let enabled = |variant: &Value| variant["disabled"] != true;
    let names: Vec<&str> = match &card["variants"] {
        Value::Array(all) => {
            all.iter().filter(|v| enabled(v)).filter_map(|v| v["id"].as_str()).collect()
        }
        Value::Object(all) => {
            all.iter().filter(|(_, v)| enabled(v)).map(|(name, _)| name.as_str()).collect()
        }
        _ => vec![],
    };
    let mut seen = HashSet::new();
    let mut efforts: Vec<String> = names
        .into_iter()
        .filter(|name| !NOT_EFFORTS.contains(name) && seen.insert(*name))
        .map(Into::into)
        .collect();
    efforts.sort_by_key(|name| {
        EFFORTS.iter().position(|known| known == name).unwrap_or(EFFORTS.len())
    });
    efforts
}

fn released(card: &Value) -> String {
    match (card["release_date"].as_str(), card["time"]["released"].as_i64()) {
        (Some(date), _) => date.to_owned(),
        (None, Some(at)) if at > 0 => date(at / DAY),
        _ => String::new(),
    }
}

fn date(days_since_1970: i64) -> String {
    let days = days_since_1970 + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn months(date: &str) -> Option<i32> {
    let mut parts = date.split('-').map(|part| part.parse::<i32>().ok());
    Some(parts.next()?? * 12 + parts.next()??)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{super::shown, *};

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
        let models = read(&output.concat()).unwrap();
        assert_eq!(shown(&models), ["Otro 1", "Sol 6", "-Sol 6 Fast", "-Sol 5", "-Mini 5"]);
        assert_eq!(models[1].name, "uno/sol-6");
        assert!(read("uno/roto\n{\"name\": ").is_err());
    }

    #[test]
    fn variants_of_version_2_are_the_efforts() {
        let output = include_str!("../../tests/fixtures/models/opencode/model-list.synthetic.json");
        let models = read(output).unwrap();
        let told: Vec<_> = models
            .iter()
            .map(|m| (&m.name[..], m.efforts.join(" "), m.default_effort.as_deref(), m.older))
            .collect();
        assert_eq!(
            told,
            [
                ("anthropic/claude-x", "low medium high xhigh max".into(), Some("high"), false),
                ("openai/gpt-x", "none low medium high turbo".into(), Some("medium"), false),
                ("openai/gpt-x-old", String::new(), None, true),
                ("zai/glm-x", "none thinking".into(), None, false),
            ]
        );
    }

    #[test]
    fn variants_of_version_1_are_the_efforts() {
        let efforts = |variants: Value| {
            let card = json!({ "providerID": "uno", "name": "M", "variants": variants });
            read(&format!("uno/m\n{card:#}\n")).unwrap().remove(0).efforts
        };
        let known = json!({ "high": { "reasoningEffort": "high" }, "low": {}, "max": {},
            "minimal": {}, "medium": { "disabled": true }, "otro": {} });
        assert_eq!(efforts(known), ["minimal", "low", "high", "max", "otro"]);
        for unknown in [Value::Null, json!({}), json!([]), json!("high"), json!(["high", 3])] {
            assert!(efforts(unknown).is_empty());
        }
    }

    #[test]
    fn days_become_dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(11_016), "2000-02-29");
        assert_eq!(date(20_454), "2026-01-01");
    }
}
