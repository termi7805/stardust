use anyhow::{Result, bail};
use serde_json::{Value, json};
use stardust_core::{Backend, Billing, Engine, Problem, Usage, UsageNote, UsageWindow};

use super::{DAY, HOUR, MAX_WINDOWS};
use crate::{
    Tools,
    engines::{self, Launch},
    query::{Next, converse_in},
    text,
};

#[derive(Default)]
struct Answer {
    plan: Option<String>,
    report: String,
}

pub async fn read(tools: &Tools) -> Result<Usage> {
    let backend = Backend::Antigravity;
    let mut launch = engines::launch(
        tools,
        &Engine::new(backend, None),
        stardust_core::PermissionMode::Sandbox,
        "",
        "",
    )?;
    if launch.long_lived_key {
        return Ok(Usage { billing: Billing::ApiKey, ..Usage::default() });
    }
    launch.env.push(("TZ", "UTC".into()));
    let client = json!({ "name": "stardust", "version": env!("CARGO_PKG_VERSION") });
    let hello = json!({ "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": client });
    let mut asked = false;
    let output = converse_in(
        tools,
        backend,
        move |home| {
            let session = json!({ "cwd": home, "mcpServers": [] });
            Ok(Launch {
                args: vec!["acp".into()],
                input: request(1, "initialize", hello) + &request(2, "session/new", session),
                acp: None,
                ..launch
            })
        },
        |line| {
            let Ok(message) = serde_json::from_str::<Value>(line) else { return Next::Wait };
            if message["id"] == 3 || !message["error"].is_null() {
                return Next::Done;
            }
            let params = &message["params"];
            let commands = params["update"]["availableCommands"].as_array();
            let Some(commands) = commands.filter(|_| !asked) else { return Next::Wait };
            let understood = commands.iter().any(|command| command["name"] == "usage");
            if !understood {
                return Next::Done;
            }
            asked = true;
            let prompt = json!([{ "type": "text", "text": "/usage" }]);
            let params = json!({ "sessionId": params["sessionId"], "prompt": prompt });
            Next::Say(request(3, "session/prompt", params))
        },
    )
    .await?;
    Ok(report(&answer(&output)?))
}

fn request(id: u32, method: &str, params: Value) -> String {
    format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

fn answer(output: &str) -> Result<Answer> {
    let tool = Backend::Antigravity;
    let mut answer = Answer::default();
    for message in output.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
        if let Some(error) = message["error"]["message"].as_str() {
            if error.to_lowercase().contains("authentication") {
                bail!(Problem::SessionExpired { tool });
            }
            bail!(Problem::ToolFailed { tool, code: None, reason: text::one_line(error, 300) });
        }
        if message["id"] == 2 {
            let plan = message["result"]["_meta"]["antigravity"]["tier"]["name"].as_str();
            answer.plan = plan.map(|plan| text::one_line(plan, 60)).filter(|p| !p.is_empty());
        }
        let update = &message["params"]["update"];
        if update["sessionUpdate"] == "agent_message_chunk" {
            answer.report += update["content"]["text"].as_str().unwrap_or_default();
        }
    }
    Ok(answer)
}

fn report(answer: &Answer) -> Usage {
    let mut usage = Usage { plan: answer.plan.clone(), ..Usage::default() };
    if answer.report.is_empty() {
        usage.note = Some(UsageNote::Outdated);
        return usage;
    }
    let mut group = String::new();
    for line in answer.report.lines().skip_while(|line| line.trim() != "### Quota").skip(1) {
        if let Some((title, _)) = line.strip_prefix("- **").and_then(|line| line.split_once("**")) {
            group = short(title);
        } else if let Some(limit) = line.strip_prefix("  - ").filter(|_| !group.is_empty()) {
            usage.windows.extend(window(&group, limit));
        }
    }
    usage.windows.truncate(MAX_WINDOWS);
    if usage.windows.is_empty() {
        usage.note = Some(UsageNote::NotTold);
    } else if usage.windows.iter().all(|w| w.used < Some(100)) {
        usage.billing = Billing::Subscription;
    }
    usage
}

fn short(group: &str) -> String {
    let group = text::one_line(group, 60);
    let name = group.strip_suffix(" Models").or(group.strip_suffix(" models")).unwrap_or(&group);
    name.replace(" and ", ", ")
}

fn window(group: &str, limit: &str) -> Option<UsageWindow> {
    let (name, state) = limit.split_once(": ")?;
    let (remaining, resets_at) = match state.split_once(" (resets ") {
        Some((remaining, resets)) => (remaining, seconds(resets.trim_end_matches(')'))),
        None => (state, None),
    };
    if remaining.trim() == "disabled" {
        return None;
    }
    let left = remaining.trim().strip_suffix('%').and_then(|left| left.parse::<u16>().ok());
    let minutes = match name.trim() {
        "Weekly Limit Remaining" => Some(7 * DAY),
        "Five Hour Limit Remaining" => Some(5 * HOUR),
        _ => None,
    };
    let used = left.map(|left| 100u16.saturating_sub(left));
    Some(UsageWindow { minutes, scope: Some(group.into()), used, resets_at })
}

fn seconds(time: &str) -> Option<u64> {
    let time = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M UTC", time).ok()?;
    let time = time.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_second();
    u64::try_from(time).ok().filter(|seconds| *seconds > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = "### Session\n- Context: 0 / 1048576 tokens (0%)\n- Total tokens: 0\n\n\
        ### Quota\n- Within each group, models share a weekly limit and a 5-hour limit.\n\
        - **Gemini Models**: Models within this group: Gemini 4 Neon, Orchestrator (Neon)\n  \
        - Weekly Limit Remaining: 88% (resets 2026-12-23 08:01 UTC)\n  \
        - Five Hour Limit Remaining: 100% (resets 1970-01-01 00:00 UTC)\n\
        - **Claude and GPT models**: Models within this group: Claude Opus 5.5\n  \
        - Weekly Limit Remaining: 40% (resets 2026-12-23 08:46 UTC)\n  \
        - Five Hour Limit Remaining: quota info unavailable";

    fn told(text: &str) -> Usage {
        report(&Answer { plan: Some("Google AI Pro".into()), report: text.into() })
    }

    #[test]
    fn the_report_becomes_windows() {
        let usage = told(REPORT);
        let windows: Vec<_> = usage
            .windows
            .iter()
            .map(|w| (w.minutes.unwrap(), w.scope.as_deref().unwrap(), w.used, w.resets_at))
            .collect();
        assert_eq!(
            windows,
            [
                (10_080, "Gemini", Some(12), Some(1_798_012_860)),
                (300, "Gemini", Some(0), None),
                (10_080, "Claude, GPT", Some(60), Some(1_798_015_560)),
                (300, "Claude, GPT", None, None),
            ]
        );
        assert_eq!((usage.billing, usage.note), (Billing::Subscription, None));
        let spent = REPORT.replace("40%", "0%").replace("quota info unavailable", "disabled");
        let usage = told(&spent);
        assert_eq!((usage.windows.len(), usage.billing), (3, Billing::Unknown));
    }

    #[test]
    fn what_is_not_told_is_unknown() {
        assert_eq!(told("").note, Some(UsageNote::Outdated));
        for text in ["### Quota\n- Unable to retrieve account quota: 503", "otra cosa"] {
            let usage = told(text);
            assert_eq!((usage.windows.len(), usage.note), (0, Some(UsageNote::NotTold)));
        }
        for time in ["2026-13-01 00:00 UTC", "2026-12-23 08:01 CET", "2026 UTC"] {
            assert_eq!(seconds(time), None, "{time}");
        }
    }
}
