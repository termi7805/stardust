use std::cell::Cell;

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::{Backend, Billing, Engine, Problem, Usage, UsageWindow};

use super::{DAY, HOUR, MAX_WINDOWS, percent};
use crate::{
    Tools,
    engines::{self, Launch},
    problem::Because,
    query::ask,
    text,
};

const START: &str = "stardust-start";
const LIMITS: &str = "stardust-limits";
const NO_TRAFFIC: &str = "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC";
const QUIET: [&str; 2] = ["DISABLE_TELEMETRY", "DISABLE_ERROR_REPORTING"];

pub async fn read(tools: &Tools) -> Result<Usage> {
    let mut launch = engines::launch(
        tools,
        &Engine::new(Backend::Claude, None),
        stardust_core::PermissionMode::Sandbox,
        "",
        "",
    )?;
    if launch.long_lived_key {
        return Ok(Usage { billing: Billing::ApiKey, ..Usage::default() });
    }
    let_it_ask(&mut launch);
    launch.args.push("--input-format=stream-json".into());
    let request =
        |id, request| json!({ "type": "control_request", "request_id": id, "request": request });
    launch.input = format!(
        "{}\n{}\n",
        request(START, json!({ "subtype": "initialize" })),
        request(LIMITS, json!({ "subtype": "get_usage", "skip_behaviors": true })),
    );
    let left = Cell::new(2u8);
    let output = ask(tools, Backend::Claude, launch, |line| {
        if serde_json::from_str::<Value>(line).is_ok_and(|e| e["type"] == "control_response") {
            left.set(left.get().saturating_sub(1));
        }
        left.get() == 0
    })
    .await?;
    understand(&output)
}

fn let_it_ask(launch: &mut Launch) {
    launch.env.retain(|(name, _)| *name != NO_TRAFFIC);
    launch.env.extend(QUIET.map(|name| (name, "1".into())));
}

fn understand(output: &str) -> Result<Usage> {
    let answer = |id: &str| {
        let events = output.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
        events
            .map(|mut event| event["response"].take())
            .find(|r| r["request_id"] == id && r["subtype"] == "success")
            .map(|mut r| r["response"].take())
    };
    let start = answer(START).because(Problem::NoUsage { tool: Backend::Claude })?;
    let limits = answer(LIMITS).because(Problem::NoUsage { tool: Backend::Claude })?;
    let mut usage = report(&limits);
    usage.plan = usage.plan.or_else(|| plan(&start["account"]["subscriptionType"]));
    let source = start["account"]["apiKeySource"].as_str().unwrap_or("none");
    if usage.plan.is_none() && source != "none" {
        usage.billing = Billing::ApiKey;
    }
    Ok(usage)
}

fn plan(value: &Value) -> Option<String> {
    let name = text::one_line(value.as_str()?, 40);
    let mut chars = name.strip_prefix("Claude ").unwrap_or(&name).trim().chars();
    Some(chars.next()?.to_uppercase().chain(chars).collect())
}

fn report(report: &Value) -> Usage {
    let limits = &report["rate_limits"];
    let known = [
        ("five_hour", 5 * HOUR, None),
        ("seven_day", 7 * DAY, None),
        ("seven_day_opus", 7 * DAY, Some("Opus")),
        ("seven_day_sonnet", 7 * DAY, Some("Sonnet")),
    ];
    let known = known
        .into_iter()
        .map(|(id, minutes, scope)| (minutes, scope.map(str::to_owned), &limits[id]));
    let scoped = limits["model_scoped"].as_array().into_iter().flatten().filter_map(|limit| {
        Some((7 * DAY, Some(text::one_line(limit["display_name"].as_str()?, 40)), limit))
    });
    let mut windows: Vec<UsageWindow> = vec![];
    for (minutes, scope, limit) in known.chain(scoped).take(MAX_WINDOWS) {
        let used = limit["utilization"].as_f64().and_then(percent);
        let resets_at = limit["resets_at"].as_str().and_then(seconds);
        let minutes = Some(minutes);
        let repeated = windows.iter().any(|w| w.minutes == minutes && w.scope == scope);
        if (used.is_some() || resets_at.is_some()) && !repeated {
            windows.push(UsageWindow { minutes, scope, used, resets_at });
        }
    }
    let spent = windows.iter().any(|w| w.scope.is_none() && w.used >= Some(100));
    let billing = match (windows.is_empty(), spent, limits["extra_usage"]["is_enabled"].as_bool()) {
        (true, ..) | (_, true, None) => Billing::Unknown,
        (_, true, Some(true)) => Billing::Credits,
        _ => Billing::Subscription,
    };
    Usage { plan: plan(&report["subscription_type"]), billing, windows, note: None }
}

fn seconds(date: &str) -> Option<u64> {
    date.parse::<jiff::Timestamp>().ok()?.as_second().try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(five: u32, extra: Value) -> Value {
        json!({ "subscription_type": "max", "rate_limits_available": true, "rate_limits": {
            "five_hour": { "utilization": five, "resets_at": "2026-12-24T18:00:00.5+00:00" },
            "seven_day": { "utilization": 41.9, "resets_at": "2026-12-28T10:00:00+01:00" },
            "seven_day_opus": null,
            "model_scoped": [{ "display_name": "Fable", "utilization": 100, "resets_at": null }],
            "extra_usage": extra } })
    }

    #[test]
    fn limits_become_windows() {
        let usage = report(&limits(12, Value::Null));
        assert_eq!((usage.plan.as_deref(), usage.billing), (Some("Max"), Billing::Subscription));
        let window = |minutes, scope: Option<&str>, used, resets_at| UsageWindow {
            minutes: Some(minutes),
            scope: scope.map(Into::into),
            used: Some(used),
            resets_at,
        };
        assert_eq!(
            usage.windows,
            [
                window(300, None, 12, Some(1_798_135_200)),
                window(10_080, None, 41, Some(1_798_448_400)),
                window(10_080, Some("Fable"), 100, None),
            ]
        );
        for (extra, billing) in [
            (json!({ "is_enabled": true }), Billing::Credits),
            (json!({ "is_enabled": false }), Billing::Subscription),
            (Value::Null, Billing::Unknown),
        ] {
            assert_eq!(report(&limits(100, extra)).billing, billing);
        }
    }

    #[test]
    fn claude_can_ask_for_the_limits_and_nothing_else() {
        let env = [NO_TRAFFIC, "DISABLE_AUTOUPDATER"].map(|name| (name, "1".into())).into();
        let mut launch = Launch { env, ..Launch::default() };
        let_it_ask(&mut launch);
        let names: Vec<_> = launch.env.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["DISABLE_AUTOUPDATER", QUIET[0], QUIET[1]]);
    }

    #[test]
    fn what_is_not_said_is_not_known() {
        let recording = include_str!("../../tests/fixtures/usage/claude/signed-out.jsonl");
        let recording =
            recording.replace("stardust-inicio", START).replace("stardust-limites", LIMITS);
        assert_eq!(understand(&recording).unwrap(), Usage::default());
        assert!(understand("ruido\n{}\n").is_err());
        assert_eq!(seconds("2026-12-24"), None);
    }
}
