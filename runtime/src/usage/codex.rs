use std::cell::Cell;

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use stardust_core::{Backend, Billing, Engine, Problem, Usage, UsageNote, UsageWindow};

use super::{DAY, MAX_WINDOWS, percent};
use crate::{
    Tools,
    engines::{self, Launch},
    query::ask,
    text,
};

const ACCOUNT: u64 = 1;
const LIMITS: u64 = 2;
const MAIN: &str = "codex";

pub async fn read(tools: &Tools) -> Result<Usage> {
    let client = json!({ "name": "stardust", "title": "Stardust",
        "version": env!("CARGO_PKG_VERSION") });
    let messages = [
        json!({ "id": 0, "method": "initialize", "params": { "clientInfo": client } }),
        json!({ "method": "initialized" }),
        json!({ "id": ACCOUNT, "method": "account/read", "params": {} }),
        json!({ "id": LIMITS, "method": "account/rateLimits/read",
            "params": { "excludeResetCreditDetails": true } }),
    ];
    let launch = Launch {
        args: vec!["app-server".into()],
        input: messages.iter().map(|message| format!("{message}\n")).collect(),
        ..engines::launch(
            tools,
            &Engine::new(Backend::Codex, None),
            stardust_core::PermissionMode::Sandbox,
            "",
            "",
        )?
    };
    let left = Cell::new(2u8);
    let output = ask(tools, Backend::Codex, launch, |line| {
        if response(line).is_some_and(|r| r["id"] != 0) {
            left.set(left.get().saturating_sub(1));
        }
        left.get() == 0
    })
    .await?;
    understand(&output)
}

fn response(line: &str) -> Option<Value> {
    let message: Value = serde_json::from_str(line).ok()?;
    let answers = message.get("result").or(message.get("error")).is_some();
    (answers && message["id"].is_u64()).then_some(message)
}

fn understand(output: &str) -> Result<Usage> {
    let tool = Backend::Codex;
    let answer = |id| output.lines().filter_map(response).find(|r| r["id"] == id);
    let (account, limits) = (answer(ACCOUNT), answer(LIMITS).unwrap_or_default());
    ensure!(account.is_some() || !limits.is_null(), Problem::NoUsage { tool });
    let account = account.unwrap_or_default();
    let account_plan = match account.get("result").map(|result| &result["account"]) {
        Some(account) => match account["type"].as_str() {
            Some("chatgpt") => plan(&account["planType"]),
            Some("apiKey") => {
                return Ok(Usage { billing: Billing::ApiKey, ..Usage::default() });
            }
            Some(_) => {
                return Ok(Usage { note: Some(UsageNote::NotTold), ..Usage::default() });
            }
            None => bail!(Problem::SessionExpired { tool }),
        },
        None => None,
    };
    let rejected = limits["error"]["message"].as_str().is_some_and(|e| e.contains("401"));
    ensure!(!rejected, Problem::SessionExpired { tool });
    let Some(limits) = limits.get("result") else {
        ensure!(account.get("result").is_some(), Problem::NoUsage { tool });
        let note = Some(UsageNote::Unread);
        return Ok(Usage { plan: account_plan, note, ..Usage::default() });
    };
    let main = &limits["rateLimits"];
    Ok(Usage {
        plan: plan(&main["planType"]).or(account_plan),
        billing: billing(limits),
        windows: windows(limits),
        note: stopped(main).then_some(UsageNote::Blocked),
    })
}

fn plan(plan: &Value) -> Option<String> {
    let name = match plan.as_str()? {
        "" | "unknown" => return None,
        "pro" => "Pro (More)",
        "prolite" => "Pro",
        "promax" => "Pro (Max)",
        "self_serve_business_prolite" => "Business ProLite",
        "self_serve_business_usage_based" => "Business",
        "enterprise_cbp_usage_based"
        | "enterprise_cbp_automation"
        | "ent26"
        | "hc_consumption"
        | "law"
        | "finserv" => "Enterprise",
        "sci" => "Academic Researchers",
        "sci_plus" => "Academic Researchers Plus",
        other => {
            let words = other.split('_').filter(|word| !word.is_empty()).map(|word| {
                let mut chars = word.chars();
                chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
            });
            return Some(text::one_line(&words.collect::<Vec<String>>().join(" "), 40));
        }
    };
    Some(name.into())
}

fn billing(limits: &Value) -> Billing {
    let main = &limits["rateLimits"];
    let by_use = main["planType"]
        .as_str()
        .is_some_and(|plan| plan.ends_with("usage_based") || plan.ends_with("consumption"));
    let credits = main["credits"]["unlimited"] == true || main["credits"]["hasCredits"] == true;
    match limits["ordinaryUsageAllowed"].as_bool() {
        Some(_) if by_use => Billing::Unknown,
        Some(false) if credits && !stopped(main) => Billing::Credits,
        Some(_) => Billing::Subscription,
        None => Billing::Unknown,
    }
}

fn stopped(main: &Value) -> bool {
    main["spendControlReached"] == true
        || main["rateLimitReachedType"].as_str().is_some_and(|kind| kind != "rate_limit_reached")
}

fn windows(limits: &Value) -> Vec<UsageWindow> {
    let main = &limits["rateLimits"];
    let mut all = vec![];
    add_windows(&mut all, main, None);
    let monthly = &main["individualLimit"];
    if monthly["limit"].as_str().is_some_and(|limit| limit != "unlimited") {
        all.push(UsageWindow {
            minutes: Some(30 * DAY),
            scope: None,
            used: monthly["remainingPercent"].as_f64().and_then(|left| percent(100. - left)),
            resets_at: time(&monthly["resetsAt"]),
        });
    }
    let main_id = main["limitId"].as_str().unwrap_or(MAIN);
    let mut others: Vec<_> =
        limits["rateLimitsByLimitId"].as_object().into_iter().flatten().collect();
    others.retain(|(id, _)| *id != main_id);
    others.sort_by_key(|(id, _)| *id);
    for (id, other) in others {
        add_windows(&mut all, other, Some(other["limitName"].as_str().unwrap_or(id)));
    }
    all.truncate(MAX_WINDOWS);
    all
}

fn add_windows(all: &mut Vec<UsageWindow>, limit: &Value, name: Option<&str>) {
    let windows = ["primary", "secondary"].map(|key| &limit[key]);
    all.extend(windows.into_iter().filter(|window| window.is_object()).map(|window| {
        let minutes = window["windowDurationMins"].as_u64().and_then(|m| u32::try_from(m).ok());
        UsageWindow {
            minutes: minutes.filter(|minutes| *minutes > 0),
            scope: name.map(|name| text::one_line(name, 40)),
            used: window["usedPercent"].as_f64().and_then(percent),
            resets_at: time(&window["resetsAt"]),
        }
    }));
}

fn time(value: &Value) -> Option<u64> {
    value.as_u64().filter(|seconds| *seconds > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(account: Value, limits: Value) -> Result<Usage> {
        let lines = [
            json!({ "id": 0, "result": { "userAgent": "x" } }),
            json!({ "method": "account/updated", "params": {} }),
            json!({ "id": 2, "result": limits }),
            json!({ "id": 1, "result": { "account": account, "userId": "u" } }),
        ];
        understand(&lines.map(|line| line.to_string()).join("\n"))
    }

    fn chatgpt(limits: Value) -> Usage {
        read(json!({ "type": "chatgpt", "email": "e", "planType": "plus" }), limits).unwrap()
    }

    #[test]
    fn plan_and_windows() {
        let main = json!({ "limitId": "codex", "planType": "prolite",
            "primary": { "usedPercent": 25, "windowDurationMins": 299, "resetsAt": 1000 },
            "secondary": { "usedPercent": 101, "windowDurationMins": 10080, "resetsAt": null },
            "individualLimit": { "unit": "usd", "limit": "10", "used": "3",
                "remainingPercent": 70, "resetsAt": 3000 } });
        let luna = json!({ "limitName": "Lu\nna", "primary": null,
            "secondary": { "usedPercent": 0, "windowDurationMins": 120, "resetsAt": 5 } });
        let usage = chatgpt(json!({ "ordinaryUsageAllowed": true, "rateLimits": main,
            "rateLimitsByLimitId": { "codex": main, "b": luna } }));
        assert_eq!((usage.plan.as_deref(), usage.billing), (Some("Pro"), Billing::Subscription));
        assert_eq!(usage.note, None);
        let windows: Vec<_> = usage
            .windows
            .iter()
            .map(|w| (w.minutes, w.scope.as_deref(), w.used, w.resets_at))
            .collect();
        assert_eq!(
            windows,
            [
                (Some(299), None, Some(25), Some(1000)),
                (Some(10_080), None, Some(101), None),
                (Some(43_200), None, Some(30), Some(3000)),
                (Some(120), Some("Lu"), Some(0), Some(5)),
            ]
        );
    }

    #[test]
    fn credits_are_only_claimed_when_codex_says_so() {
        let state = |allowed: Value, reached: Value, spend: bool| {
            let usage = chatgpt(json!({ "ordinaryUsageAllowed": allowed, "rateLimits": {
                "primary": { "usedPercent": 100 }, "credits": { "hasCredits": true },
                "rateLimitReachedType": reached, "spendControlReached": spend } }));
            (usage.billing, usage.note)
        };
        let reached = json!("rate_limit_reached");
        assert_eq!(state(json!(false), reached, false), (Billing::Credits, None));
        assert_eq!(state(json!(true), Value::Null, false), (Billing::Subscription, None));
        assert_eq!(state(Value::Null, Value::Null, false), (Billing::Unknown, None));
        let blocked = (Billing::Subscription, Some(UsageNote::Blocked));
        assert_eq!(state(json!(false), Value::Null, true), blocked);
        let kind = json!("workspace_member_credits_depleted");
        assert_eq!(state(json!(false), kind, false), blocked);
    }

    #[test]
    fn without_limits() {
        let key = read(json!({ "type": "apiKey" }), Value::Null).unwrap();
        assert!(key.billing == Billing::ApiKey && key.windows.is_empty());
        assert!(read(Value::Null, Value::Null).is_err() && understand("no es JSON").is_err());
        let output = r#"{"error":{"code":-32600,"message":"plan type is required"},"id":1}
{"error":{"code":-32603,"message":"GET https://chatgpt.com/x failed: 401 Unauthorized"},"id":2}"#;
        let error = understand(output).unwrap_err();
        let expired = Problem::SessionExpired { tool: Backend::Codex };
        assert_eq!(error.downcast_ref::<Problem>(), Some(&expired));
        let output = r#"{"id":1,"result":{"account":{"type":"chatgpt","planType":"edu_plus"}}}
{"id":2,"error":{"code":-32603,"message":"SECRETO"}}"#;
        let usage = understand(output).unwrap();
        assert_eq!(
            (usage.plan.as_deref(), usage.note),
            (Some("Edu Plus"), Some(UsageNote::Unread))
        );
    }
}
