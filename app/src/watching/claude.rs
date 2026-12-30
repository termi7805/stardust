use stardust_core::Backend;

use super::{
    hooks::{Event, Hooks},
    shown,
};
use crate::text::live;

const WAITS: &str =
    "permission_prompt|idle_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input";

const fn event(name: &'static str, background: bool) -> Event {
    Event { name, matcher: None, background }
}

pub const HOOKS: Hooks = Hooks {
    backend: Backend::Claude,
    starts: "claude -p",
    folder: ("CLAUDE_CONFIG_DIR", ".claude"),
    file: "settings.json",
    arguments: &["hook"],
    windows_args: true,
    events: &[
        event("SessionStart", true),
        event("UserPromptSubmit", true),
        event("PreToolUse", true),
        event("SubagentStart", true),
        event("SubagentStop", true),
        Event { name: "Notification", matcher: Some(WAITS), background: true },
        event("Stop", false),
        event("StopFailure", false),
        event("SessionEnd", false),
    ],
    note: None,
    warnings: |_, path, settings| {
        let path = shown(path);
        let off = settings.get("disableAllHooks") == Some(&true.into());
        off.then(|| live!(watching.muted, path = path)).into_iter().collect()
    },
};
