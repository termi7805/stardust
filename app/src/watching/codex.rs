use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stardust_core::Backend;
use toml::Table;

use super::{
    hooks::{Event, Hooks},
    read, shown,
};
use crate::text::{Live, live};

const USUAL_TIMEOUT: u64 = 600;

const fn event(name: &'static str, background: bool) -> Event {
    Event { name, matcher: None, background }
}

pub const HOOKS: Hooks = Hooks {
    backend: Backend::Codex,
    starts: "codex exec",
    folder: ("CODEX_HOME", ".codex"),
    file: "hooks.json",
    arguments: &["hook", "codex"],
    windows_args: false,
    events: &[
        event("SessionStart", true),
        event("UserPromptSubmit", true),
        event("PreToolUse", true),
        event("SubagentStart", true),
        event("SubagentStop", true),
        event("PermissionRequest", false),
        event("PostModelRequest", false),
        event("Stop", false),
        event("Interrupt", false),
        event("SessionEnd", false),
    ],
    note: Some(|| live!(watching.will_ask)),
    warnings,
};

fn warnings(hooks: &Hooks, path: &Path, settings: &Value) -> Vec<Live> {
    let ours = hooks.places(settings);
    if ours.is_empty() {
        return vec![];
    }
    let config = path.with_file_name("config.toml");
    let text = read(&config).ok().flatten().unwrap_or_default();
    let table: Table = text.parse().unwrap_or_default();
    let feature = |name: &str| table.get("features")?.get(name)?.as_bool();
    if feature("hooks").or_else(|| feature("codex_hooks")) == Some(false) {
        let path = shown(&config);
        return vec![live!(watching.hooks_off, path = path)];
    }
    let approved = ours.iter().all(|(place, handler)| {
        let state = state(&table, path, place);
        state.is_some_and(|state| {
            state.get("enabled").and_then(toml::Value::as_bool) != Some(false)
                && state.get("trusted_hash").and_then(toml::Value::as_str)
                    == Some(&fingerprint(&snake(&place.0), handler))
        })
    });
    if approved { vec![] } else { vec![live!(watching.unapproved)] }
}

fn state<'a>(
    config: &'a Table,
    path: &Path,
    (event, group, handler): &(String, usize, usize),
) -> Option<&'a toml::Value> {
    let states = config.get("hooks")?.get("state")?;
    let of =
        |path: &Path| states.get(format!("{}:{}:{group}:{handler}", path.display(), snake(event)));
    of(path).or_else(|| of(&path.canonicalize().ok()?))
}

fn snake(event: &str) -> String {
    let mut name = String::new();
    for letter in event.chars() {
        if letter.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(letter.to_ascii_lowercase());
    }
    name
}

fn fingerprint(event: &str, handler: &Value) -> String {
    let known = json!({
        "event_name": event,
        "hooks": [{
            "async": handler.get("async").unwrap_or(&false.into()),
            "command": handler["command"],
            "timeout": handler.get("timeout").unwrap_or(&USUAL_TIMEOUT.into()),
            "type": "command",
        }],
    });
    let digest = Sha256::digest(known.to_string());
    digest.iter().fold("sha256:".to_owned(), |text, byte| format!("{text}{byte:02x}"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::Found, *};

    const APPROVED: [(&str, bool, &str); 3] = [
        ("stop", false, "e55ae0dafb6b4bbdacbc1eb61ea6e20ff090198f05e429c9692fe5b09969cf0d"),
        ("interrupt", false, "ec756add72781c784d1e2394a3da1b1048f6e6c0be2be0448e3ab4c179c30558"),
        ("session_start", true, "d611d345abcc5839c8ca21a5dfff89939e4ceea82113d24fac4c06831f24ae2a"),
    ];

    #[test]
    fn an_approval_is_recognised_as_codex_writes_it() {
        for (event, background, hash) in APPROVED {
            let handler = match background {
                true => json!({ "type": "command", "command": "/box/hook.sh", "async": true }),
                false => json!({ "type": "command", "command": "/box/hook.sh", "timeout": 2 }),
            };
            assert_eq!(fingerprint(event, &handler), format!("sha256:{hash}"), "{event}");
        }
        assert_eq!(snake("PostModelRequest"), "post_model_request");
    }

    #[test]
    fn it_warns_until_the_person_approves_the_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let (path, config) = (dir.path().join("hooks.json"), dir.path().join("config.toml"));
        let own = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "x"}]}]}}"#;
        fs::write(&path, own).unwrap();
        let look = || Found::read(&HOOKS, path.clone(), "/opt/stardust".into()).unwrap();
        assert!(look().warnings.is_empty(), "apagado no hay nada que aprobar");
        look().turn(true).unwrap();
        assert_eq!(look().warnings, [live!(watching.unapproved)]);
        let hooks = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut states = "model = \"m\"\n".to_owned();
        for ((event, group, handler), value) in HOOKS.places(&hooks) {
            assert_eq!(group, usize::from(event == "Stop"), "los suyos van antes");
            let event = snake(&event);
            let hash = fingerprint(&event, &value);
            let path = path.display();
            states += &format!(
                "[hooks.state.'{path}:{event}:{group}:{handler}']\ntrusted_hash = \"{hash}\"\n"
            );
        }
        fs::write(&config, &states).unwrap();
        assert!(look().warnings.is_empty());
        fs::write(&config, format!("{states}enabled = false\n")).unwrap();
        assert_eq!(look().warnings, [live!(watching.unapproved)]);
        fs::write(&config, states.replacen("sha256:", "sha256:0", 1)).unwrap();
        assert_eq!(look().warnings, [live!(watching.unapproved)], "han cambiado");
        fs::write(&config, format!("{states}[features]\nhooks = false\n")).unwrap();
        let path = shown(&config);
        assert_eq!(look().warnings, [live!(watching.hooks_off, path = path)]);
        look().turn(false).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("hooks.json")).unwrap(), own);
        assert!(fs::read_to_string(&config).unwrap().starts_with(&states), "no se toca");
    }
}
