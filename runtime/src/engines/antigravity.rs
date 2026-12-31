use anyhow::Result;
use serde_json::Value;
use stardust_core::{Backend, Engine, PermissionDecision, PermissionMode};

use super::{Launch, Parser, Progress, enter};
use crate::{
    acp::{Client, Update},
    sandbox::Tools,
};

pub fn launch(
    tools: &Tools,
    engine: &Engine,
    mode: PermissionMode,
    place: &str,
    prompt: &str,
) -> Result<Launch> {
    let mut client = Client::for_engine(engine, None).with_auto_approve(!mode.asks());
    if !prompt.is_empty() {
        client.prompt(&super::with_place(place, prompt));
    }
    let args: Vec<String> = match mode {
        PermissionMode::Sandbox | PermissionMode::FullAccess => {
            ["acp", "--dangerously-skip-permissions"].map(Into::into).into()
        }
        PermissionMode::Ask => ["acp", "--mode=accept-edits"].map(Into::into).into(),
        PermissionMode::Automatic => ["acp", "--mode=auto"].map(Into::into).into(),
    };
    let launch = Launch {
        args,
        input: client.output(),
        env: vec![("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true".into())],
        acp: Some(client),
        ..Launch::default()
    };
    let mut launch = enter(tools, Backend::Antigravity, launch)?;
    if launch.account.is_none() {
        let settings = br#"{"modelProvider":"gemini"}"#.to_vec();
        launch.files.push((".gemini/antigravity-cli/settings.json", settings));
    }
    Ok(launch)
}

impl Client {
    pub fn for_engine(engine: &Engine, resume: Option<&str>) -> Self {
        let model = match (&engine.model, &engine.effort) {
            (Some(model), Some(effort)) => Some(format!("{model}-{effort}")),
            (model, _) => model.clone(),
        };
        Self::new(model.as_deref(), resume)
    }
}

pub struct Events {
    client: Client,
    pending: String,
}

impl Events {
    pub fn new(client: Option<Client>) -> Self {
        Self { client: client.unwrap_or_default(), pending: String::new() }
    }

    fn flush(&mut self, progress: &mut Progress) {
        let text = std::mem::take(&mut self.pending);
        if !text.trim().is_empty() {
            progress.speak(text.trim());
        }
    }
}

const MAX_PENDING: usize = 16 * 1024;

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        for update in self.client.receive(event) {
            let same = matches!(
                update,
                Update::Text { new: false, .. } | Update::Usage(_) | Update::Commands(_)
            );
            if !same || self.pending.len() > MAX_PENDING {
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
                Update::Ended(Ok(text)) => progress.succeed(&text),
                Update::Ended(Err(error)) => progress.fail(&error),
            }
        }
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        self.client.decide_permission(id, decision)
    }

    fn deny_pending(&mut self) {
        self.client.deny_all_pending();
    }

    fn reply(&mut self) -> String {
        self.client.output()
    }

    fn listening(&self) -> bool {
        self.client.busy()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use stardust_core::Spent;

    use super::*;
    use crate::{
        engines::{
            Stream,
            tests::{replay_in, steps},
        },
        run::RunEvent,
    };

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/acp/antigravity/", $name))
        };
    }

    fn replay(lines: &str) -> (Result<String>, String, Vec<RunEvent>) {
        let mut client = Client::new(None, None).with_auto_approve(true);
        client.prompt("haz algo");
        replay_in(Stream::new(Backend::Antigravity, Some(client), None), lines, Some(0))
    }

    #[test]
    fn the_effort_completes_the_model_name() {
        for (model, effort, sent) in [
            (Some("gemini-4-neon"), Some("high"), Some("gemini-4-neon-high")),
            (Some("gemini-4-neon-high"), None, Some("gemini-4-neon-high")),
            (Some("gemini-4-neon"), None, Some("gemini-4-neon")),
            (None, None, None),
        ] {
            let engine = Engine::new(Backend::Antigravity, model).with_effort(effort);
            let mut client = Client::for_engine(&engine, None);
            client.prompt("haz algo");
            client.receive(&json!({ "id": 1, "result": { "protocolVersion": 1 } }));
            client.output();
            client.receive(&json!({ "id": 2, "result": { "sessionId": "s" } }));
            let request: Value = serde_json::from_str(&client.output()).unwrap();
            assert_eq!(request["params"]["value"].as_str(), sent);
        }
    }

    #[test]
    fn recordings_are_understood() {
        let (outcome, log, events) = replay(recording!("tools.jsonl"));
        assert_eq!(outcome.unwrap(), "respuesta final");
        assert!(log.starts_with("modelo: gemini-4-neon-high\n▶ run_command: echo hola\n"), "{log}");
        assert!(log.ends_with("respuesta final\n"), "{log}");
        assert_eq!(steps(&events), ["+run_command", "ok"]);
        assert!(events.contains(&RunEvent::Spent(Spent { tokens: Some(30), cost_usd: None })));
        assert!(events.contains(&RunEvent::Model("gemini-4-neon-high".into())));
        assert!(events.contains(&RunEvent::Text("respuesta final".into())));

        let fail = |text| crate::problem::said(replay(text).0.unwrap_err());
        assert!(fail(recording!("usage-limit.jsonl")).contains("límite de uso"));
        assert!(fail(recording!("invalid-key.jsonl")).contains("la sesión de"));
        assert!(fail(recording!("not-logged-in.jsonl")).contains("la sesión de"));
    }
}
