use crate::problem::Because;
use stardust_core::{Engine, PermissionDecision, PermissionMode, Problem};
use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Launch, Parser, Progress, sum, usd};
use crate::{
    acp::{Client, Update},
    session::opencode::{PLUGIN, Subagents},
};

pub fn launch(
    session: &Path,
    engine: &Engine,
    mode: PermissionMode,
    place: &str,
    prompt: &str,
) -> Result<Launch> {
    if mode == PermissionMode::Automatic {
        bail!(Problem::OpencodeNoAutomatic);
    }
    let model = engine.model.as_deref();
    if model.is_none() && engine.effort.is_some() {
        bail!(Problem::ModelNeedsProvider);
    }
    let (auth, long_lived_key) = credentials(session, model)?;
    if mode == PermissionMode::Ask {
        let acp_model = match (model, engine.effort.as_deref()) {
            (Some(m), Some(e)) => Some(variant(m, e).replace('#', "/")),
            (Some(m), None) => Some(m.replace('#', "/")),
            (None, _) => None,
        };
        let mut client = Client::new(acp_model.as_deref(), None).with_auto_approve(false);
        if !prompt.is_empty() {
            client.prompt(&super::with_place(place, prompt));
        }
        let cfg = config_with_mode(&auth, mode)?;
        return Ok(Launch {
            args: ["acp", "--print-logs", "--log-level=error"].map(Into::into).into(),
            input: client.output(),
            files: vec![
                (PLUGIN.0, PLUGIN.1.into()),
                (".config/opencode/opencode.json", cfg),
                (".local/share/opencode/auth.json", auth),
            ],
            env: vec![("OPENCODE_DISABLE_AUTOUPDATE", "1".into())],
            long_lived_key,
            acp: Some(client),
            ..Launch::default()
        });
    }
    let mut args: Vec<String> =
        ["run", "--standalone", "--archived", "--format=json", "--auto"].map(Into::into).into();
    match (model, engine.effort.as_deref()) {
        (Some(model), Some(effort)) => args.push(format!("--model={}", variant(model, effort))),
        (Some(model), None) => args.push(format!("--model={model}")),
        (None, Some(_)) => bail!(Problem::ModelNeedsProvider),
        (None, None) => {}
    }
    args.extend(["--print-logs", "--log-level=error"].map(Into::into));
    let mut files = vec![(PLUGIN.0, PLUGIN.1.into())];
    if mode == PermissionMode::FullAccess {
        files.push((".config/opencode/opencode.json", config_with_mode(&auth, mode)?));
    }
    files.push((".local/share/opencode/auth.json", auth));
    Ok(Launch {
        args,
        input: super::with_place(place, prompt),
        files,
        env: vec![("OPENCODE_DISABLE_AUTOUPDATE", "1".into())],
        long_lived_key,
        ..Launch::default()
    })
}

pub(crate) fn config_with_mode(auth: &[u8], mode: PermissionMode) -> Result<Vec<u8>> {
    let auth: Map<String, Value> = serde_json::from_slice(auth)?;
    let (provider, value) = auth.into_iter().next().context("sin proveedores")?;
    ensure!(
        value["type"] == "api",
        "las sesiones con OpenCode necesitan una clave de API, y la cuenta de {provider} está \
         conectada de otra forma: elige un modelo de un proveedor con clave"
    );
    let settings = json!({ "apiKey": value["key"] });
    let mut cfg = json!({ "providers": { provider: { "settings": settings } } });
    match mode {
        PermissionMode::Ask => {
            cfg["permission"] = json!({ "*": "ask" });
        }
        PermissionMode::FullAccess => {
            cfg["permission"] = json!({ "*": "allow" });
        }
        PermissionMode::Sandbox | PermissionMode::Automatic => {}
    }
    Ok(cfg.to_string().into_bytes())
}

fn variant(model: &str, effort: &str) -> String {
    let base = model.split_once('#').map_or(model, |(base, _)| base);
    format!("{base}#{effort}")
}

pub fn providers(source: &Path) -> Result<Map<String, Value>> {
    let all = match from_database(&source.with_file_name("opencode.db")) {
        Some(all) => all,
        None => from_file(source)?,
    };
    ensure!(!all.is_empty(), Problem::OpencodeSignedOut);
    Ok(all)
}

fn credentials(source: &Path, model: Option<&str>) -> Result<(Vec<u8>, bool)> {
    let mut all = providers(source)?;
    let provider = match model {
        Some(model) => model.split_once('/').because(Problem::ModelNeedsProvider)?.0,
        None if all.len() == 1 => all.keys().next().because(Problem::OpencodeSignedOut)?,
        None => bail!(Problem::SeveralProviders),
    }
    .to_owned();
    let one =
        all.remove(&provider).because(Problem::NoProviderKey { provider: provider.clone() })?;
    ensure!(one["type"] == "api", Problem::OpencodeAccountOnly { provider: provider.clone() });
    Ok((json!({ provider: one }).to_string().into_bytes(), true))
}

#[derive(Deserialize)]
struct Saved {
    r#type: String,
    #[serde(default)]
    key: Option<String>,
}

impl Saved {
    fn shown(self) -> Value {
        match self.r#type.as_str() {
            "api" => json!({ "type": "api", "key": self.key }),
            other => json!({ "type": other }),
        }
    }
}

fn from_file(path: &Path) -> Result<Map<String, Value>> {
    let raw = std::fs::read(path).ok().because(Problem::OpencodeSignedOut)?;
    let all: BTreeMap<String, Saved> =
        serde_json::from_slice(&raw).ok().because(Problem::BadOpencodeAccount)?;
    Ok(all.into_iter().map(|(provider, saved)| (provider, saved.shown())).collect())
}

const CREDENTIALS: &str = "SELECT integration_id, json_extract(value, '$.type'),
    CASE json_extract(value, '$.type') WHEN 'key' THEN json_extract(value, '$.key') END
    FROM credential WHERE json_valid(value) ORDER BY active";

fn from_database(path: &Path) -> Option<Map<String, Value>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut query = db.prepare(CREDENTIALS).ok()?;
    let rows = query
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get(2)?)))
        .ok()?;
    let all: Map<_, _> = rows
        .filter_map(|row| {
            let (provider, kind, key): (_, _, Option<String>) = row.ok()?;
            let kind = match kind.as_str() {
                "key" => "api",
                "oauth" => "oauth",
                _ => return None,
            };
            Some((provider, Saved { r#type: kind.into(), key }.shown()))
        })
        .collect();
    (!all.is_empty()).then_some(all)
}

#[derive(Default)]
pub struct Events {
    tokens: u64,
    cost: Option<f64>,
    subagents: Subagents,
    acp: Option<Client>,
    pending: String,
}

impl Events {
    pub(crate) fn new(acp: Option<Client>) -> Self {
        Self { acp, ..Self::default() }
    }

    fn flush(&mut self, progress: &mut Progress) {
        let text = std::mem::take(&mut self.pending);
        if !text.trim().is_empty() {
            progress.speak(text.trim());
        }
    }
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        if let Some(client) = &mut self.acp {
            for update in client.receive(event) {
                let same = matches!(
                    update,
                    Update::Text { new: false, .. } | Update::Usage(_) | Update::Commands(_)
                );
                if !same {
                    self.flush(progress);
                }
                match update {
                    Update::Started(_) | Update::Commands(_) => {}
                    Update::Model(model) => progress.model(&model.into()),
                    Update::Text { text, .. } => self.pending.push_str(&text),
                    Update::Tool { id, name, input } => progress.start(&id, &name, &input),
                    Update::ToolEnded { id, output, failed } => progress.end(&id, &output, failed),
                    Update::PermissionRequest { id, tool, detail, allow_session } => {
                        progress.permission_request(id, tool, detail, allow_session);
                    }
                    Update::Usage(tokens) => progress.spent(Some(tokens), None),
                    Update::Ended(Ok(text)) => {
                        self.flush(progress);
                        progress.succeed(&text);
                    }
                    Update::Ended(Err(error)) => {
                        self.flush(progress);
                        progress.fail(&error);
                    }
                }
            }
            return;
        }
        let part = &event["part"];
        match event["type"].as_str() {
            Some("text") => {
                let text = part["text"].as_str().unwrap_or_default();
                progress.speak(text);
                progress.result = Some(Ok(text.trim().into()));
            }
            Some("tool_use") => {
                let (id, state) = (part["id"].as_str().unwrap_or_default(), &part["state"]);
                progress.start(id, part["tool"].as_str().unwrap_or("?"), &state["input"]);
                if let Some(subagent) = self.subagents.opened(id, part) {
                    return progress.follow(self.subagents.began(subagent));
                }
                let output = state["output"].as_str().or(state["error"].as_str());
                progress.end(id, output.unwrap_or_default(), state["status"] == "error");
            }
            Some("step_finish") => {
                self.tokens = self.tokens.saturating_add(tokens(&part["tokens"]));
                self.cost = self.cost.into_iter().chain(usd(&part["cost"])).reduce(|a, b| a + b);
                progress.spent(Some(self.tokens).filter(|tokens| *tokens > 0), self.cost);
            }
            Some("error") => {
                let error = &event["error"];
                let mut text = error["message"].as_str().unwrap_or("?").to_owned();
                if let Some(status) = error["status"].as_u64() {
                    text.push_str(&format!(" ({status})"));
                }
                progress.fail(&text);
            }
            _ => {}
        }
    }

    fn told(&mut self, told: &Value, progress: &mut Progress) {
        progress.follow(self.subagents.told(told));
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        self.acp.as_mut().is_some_and(|c| c.decide_permission(id, decision))
    }

    fn deny_pending(&mut self) {
        if let Some(client) = &mut self.acp {
            client.deny_all_pending();
        }
    }

    fn reply(&mut self) -> String {
        self.acp.as_mut().map(Client::output).unwrap_or_default()
    }

    fn listening(&self) -> bool {
        self.acp.as_ref().is_some_and(Client::busy)
    }
}

pub fn tokens(usage: &Value) -> u64 {
    let own = sum(usage, &["input", "output", "reasoning"]);
    own.saturating_add(sum(&usage["cache"], &["write"]))
}

#[cfg(test)]
mod tests {
    use stardust_core::{Backend, Spent};

    use super::*;
    use crate::{
        engines::tests::{replay, steps},
        run::RunEvent,
    };

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/perigee/opencode-cli/", $name))
        };
    }

    #[test]
    fn recordings_are_understood() {
        let (outcome, log, events) = replay(Backend::Opencode, recording!("tools.jsonl"), Some(0));
        assert_eq!(outcome.unwrap(), "hecho");
        assert!(log.starts_with("▶ read: /tmp/oc-probe/input.txt\n"), "{log}");
        assert_eq!(steps(&events), ["+read", "ok", "+write", "ok"]);
        let tokens = 5050 + 48 + 145 + 68 + 104 + 3;
        assert_eq!(
            events.last(),
            Some(&RunEvent::Spent(Spent { tokens: Some(tokens), cost_usd: Some(0.) }))
        );

        let fail =
            |text| crate::problem::said(replay(Backend::Opencode, text, Some(1)).0.unwrap_err());
        assert!(fail(recording!("concurrency-limit.synthetic.jsonl")).contains("límite de uso"));
        assert!(fail(recording!("model-unavailable.jsonl")).contains("no reconoce el modelo"));
        assert!(fail(recording!("invalid-key.jsonl")).contains("la sesión de"));
    }

    #[test]
    fn a_subagent_works_until_the_plugin_says_it_is_done() {
        let recording = include_str!("../../tests/fixtures/sessions/opencode/subagent.jsonl");
        let hear = |plugin: bool| {
            let mut stream = crate::engines::Stream::new(Backend::Opencode, None, None);
            let lines = recording.lines().map(|line| line.parse::<Value>().unwrap());
            let events = lines.flat_map(|line| match line.get("stardust") {
                Some(told) if plugin => stream.told(told).1,
                Some(_) => vec![],
                None => stream.line(line.to_string().as_bytes()).1,
            });
            events.filter(|event| !matches!(event, RunEvent::Spent(_))).collect::<Vec<_>>()
        };
        let events = hear(true);
        assert_eq!(steps(&events), ["+subagent", "ok"]);
        assert!(matches!(events[1..], [RunEvent::Text(_), RunEvent::StepEnded { .. }, _]));
        let alone = hear(false);
        assert!(matches!(alone[1..], [RunEvent::StepEnded { .. }, _, _]), "{alone:?}");
    }

    #[test]
    fn the_effort_goes_as_the_variant_of_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("auth.json");
        std::fs::write(&source, r#"{"uno":{"type":"api","key":"CLAVE"}}"#).unwrap();
        let chosen = |model, effort| {
            let engine = Engine::new(Backend::Opencode, model).with_effort(effort);
            launch(&source, &engine, PermissionMode::Sandbox, "", "hola").map(|launch| {
                let run = ["run", "--standalone", "--archived", "--format=json", "--auto"];
                assert_eq!(launch.args[..5], run);
                let own = launch.args.len() - 2;
                assert_eq!(launch.args[own..], ["--print-logs", "--log-level=error"]);
                launch.args[5..own].join(" ")
            })
        };
        assert_eq!(chosen(Some("uno/a/m"), Some("high")).unwrap(), "--model=uno/a/m#high");
        assert_eq!(chosen(Some("uno/m#low"), Some("high")).unwrap(), "--model=uno/m#high");
        assert_eq!(chosen(Some("uno/m"), None).unwrap(), "--model=uno/m");
        assert_eq!(chosen(None, None).unwrap(), "");
        let error = crate::problem::said(chosen(None, Some("high")).unwrap_err());
        assert!(error.contains("proveedor/modelo"), "{error}");
    }

    #[test]
    fn only_the_chosen_provider_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("auth.json");
        let get = |model| {
            credentials(&source, model)
                .map(|(b, _)| serde_json::from_slice::<Value>(&b).unwrap())
                .map_err(crate::problem::said)
        };
        assert!(get(None).unwrap_err().contains("opencode auth login"));
        let all = json!({"uno": {"type": "api", "key": "CLAVE1"},
            "dos": {"type": "oauth", "access": "ACCESO", "refresh": "RENOVAR", "expires": u64::MAX},
            "tres": {"type": "wellknown", "key": "X", "token": "ACCESO"}});
        std::fs::write(&source, all.to_string()).unwrap();
        assert_eq!(
            get(Some("uno/m")).unwrap(),
            json!({ "uno": { "type": "api", "key": "CLAVE1" } })
        );
        for account in ["dos/m/x", "tres/m"] {
            let error = get(Some(account)).unwrap_err();
            assert!(error.contains("claves de API") && !error.contains("ACCESO"), "{error}");
        }
        assert!(get(None).unwrap_err().contains("varios proveedores"));
        assert!(get(Some("suelto")).unwrap_err().contains("proveedor/modelo"));
        assert!(get(Some("otro/m")).unwrap_err().contains("otro"));

        let shown = Value::from(providers(&source).unwrap()).to_string();
        assert!(!shown.contains("ACCESO") && !shown.contains("RENOVAR"), "{shown}");

        let db = Connection::open(dir.path().join("opencode.db")).unwrap();
        db.execute_batch(
            r#"CREATE TABLE credential (id, integration_id, label, value, active);
INSERT INTO credential VALUES (1, 'uno', '', '{"type":"key","key":"NUEVA"}', 1);
INSERT INTO credential VALUES (2, 'dos', '', 'roto', 1);"#,
        )
        .unwrap();
        assert_eq!(get(None).unwrap(), json!({ "uno": { "type": "api", "key": "NUEVA" } }));

        db.execute_batch(
            r#"INSERT INTO credential VALUES (3, 'tres', '', '{"type":"oauth","access":"ACCESO","key":"ACCESO"}', 1);"#,
        )
        .unwrap();
        let shown = providers(&source).unwrap();
        assert_eq!(shown["tres"], json!({ "type": "oauth" }));
    }
}
