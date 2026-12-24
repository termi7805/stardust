//! OpenCode en modo no interactivo (`opencode run`).

use std::{path::Path, time::SystemTime};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};

use super::{Launch, Parser, Progress, read_session, sum};

/// `--standalone` evita el servidor compartido, que corre fuera del sandbox. `--auto` no pide
/// permisos porque el sandbox es la barrera.
pub fn launch(session: &Path, model: Option<&str>, prompt: &str) -> Result<Launch> {
    let mut args: Vec<String> =
        ["run", "--standalone", "--archived", "--format=json", "--auto"].map(Into::into).into();
    args.extend(model.map(|m| format!("--model={m}")));
    let (session, long_lived_key) = credentials(session, model)?;
    Ok(Launch {
        args,
        input: super::with_place(prompt),
        session: (".local/share/opencode/auth.json", session),
        env: vec![("OPENCODE_DISABLE_AUTOUPDATE", "1".into())],
        long_lived_key,
    })
}

/// Sesiones guardadas, por proveedor.
pub fn providers(source: &Path) -> Result<Map<String, Value>> {
    let all = match from_database(&source.with_file_name("opencode.db")) {
        Some(all) => all,
        None => read_session(source, "falta iniciar sesión en OpenCode: `opencode auth login`")?
            .as_object()
            .cloned()
            .context("la sesión de OpenCode no es válida")?,
    };
    ensure!(!all.is_empty(), "falta iniciar sesión en OpenCode: `opencode auth login`");
    Ok(all)
}

/// Solo el proveedor del modelo elegido, sin token de renovación, y si es una clave de API.
fn credentials(source: &Path, model: Option<&str>) -> Result<(Vec<u8>, bool)> {
    let mut all = providers(source)?;
    let provider = match model {
        Some(model) => model.split_once('/').context("escribe el modelo como proveedor/modelo")?.0,
        None if all.len() == 1 => all.keys().next().context("sin proveedores")?,
        None => bail!("OpenCode tiene varios proveedores: elige un modelo como proveedor/modelo"),
    }
    .to_owned();
    let mut one = all
        .remove(&provider)
        .with_context(|| format!("OpenCode no tiene sesión del proveedor {provider}"))?;
    if one["type"] == "oauth" {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis() as u64;
        ensure!(
            one["expires"].as_u64().is_none_or(|at| at == 0 || at > now + 60_000),
            "la sesión de {provider} en OpenCode ha caducado: abre `opencode` para renovarla y \
             reintenta"
        );
        one["refresh"] = "".into();
    }
    let long_lived = one["type"] != "oauth";
    Ok((json!({ provider: one }).to_string().into_bytes(), long_lived))
}

/// Desde la versión 2 las sesiones están en SQLite. Una base nueva, como la del sandbox, importa
/// el `auth.json` antiguo, así que se convierten a ese formato.
fn from_database(path: &Path) -> Option<Map<String, Value>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut query =
        db.prepare("SELECT integration_id, value FROM credential ORDER BY active").ok()?;
    let rows =
        query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).ok()?;
    let all: Map<_, _> = rows
        .filter_map(|row| {
            let (provider, value) = row.ok()?;
            let value: Value = serde_json::from_str(&value).ok()?;
            let old = match value["type"].as_str()? {
                "key" => json!({ "type": "api", "key": value["key"] }),
                "oauth" => {
                    let mut old = json!({ "type": "oauth", "refresh": "",
                        "access": value["access"], "expires": value["expires"] });
                    if let Some(account) = value["metadata"]["accountID"].as_str() {
                        old["accountId"] = account.into();
                    }
                    old
                }
                _ => return None,
            };
            Some((provider, old))
        })
        .collect();
    (!all.is_empty()).then_some(all)
}

#[derive(Default)]
pub struct Events {
    tokens: u64,
    cost: f64,
}

impl Parser for Events {
    fn event(&mut self, event: &Value, progress: &mut Progress) {
        let part = &event["part"];
        match event["type"].as_str() {
            Some("text") => {
                let text = part["text"].as_str().unwrap_or_default();
                progress.say(text);
                // El último texto es la respuesta: no hay un evento final.
                progress.succeed(text);
            }
            Some("tool_use") => {
                let (id, state) = (part["id"].as_str().unwrap_or_default(), &part["state"]);
                progress.start(id, part["tool"].as_str().unwrap_or("?"), &state["input"]);
                let output = state["output"].as_str().or(state["error"].as_str());
                progress.end(id, output.unwrap_or_default(), state["status"] == "error");
            }
            Some("step_finish") => {
                let usage = &part["tokens"];
                self.tokens = self
                    .tokens
                    .saturating_add(sum(usage, &["input", "output", "reasoning"]))
                    .saturating_add(sum(&usage["cache"], &["write"]));
                self.cost += part["cost"].as_f64().unwrap_or(0.);
                progress.usage(self.tokens, self.cost);
            }
            Some("error") => {
                let error = &event["error"];
                let mut text = error["message"].as_str().unwrap_or("motivo desconocido").to_owned();
                if let Some(status) = error["status"].as_u64() {
                    text.push_str(&format!(" ({status})"));
                }
                progress.fail(&text);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::Backend;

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
        assert_eq!(events.last(), Some(&RunEvent::Usage { tokens, cost_usd: 0. }));

        let fail = |text| replay(Backend::Opencode, text, Some(1)).0.unwrap_err().to_string();
        assert!(fail(recording!("concurrency-limit.synthetic.jsonl")).contains("límite de uso"));
        assert!(fail(recording!("model-unavailable.jsonl")).contains("no reconoce el modelo"));
        assert!(fail(recording!("invalid-key.jsonl")).contains("la sesión de"));
    }

    #[test]
    fn only_the_chosen_provider_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("auth.json");
        let get = |model| {
            credentials(&source, model)
                .map(|(b, _)| String::from_utf8(b).unwrap())
                .map_err(|e| e.to_string())
        };
        assert!(get(None).unwrap_err().contains("opencode auth login"));
        let all = json!({"uno": {"type": "api", "key": "CLAVE1"},
            "dos": {"type": "oauth", "access": "ACCESO", "refresh": "RENOVAR", "expires": u64::MAX},
            "tres": {"type": "oauth", "access": "ACCESO", "refresh": "RENOVAR", "expires": 1}});
        std::fs::write(&source, all.to_string()).unwrap();
        assert_eq!(get(Some("uno/m")).unwrap(), r#"{"uno":{"key":"CLAVE1","type":"api"}}"#);
        let two = get(Some("dos/m/x")).unwrap();
        assert!(two.contains("ACCESO") && !two.contains("RENOVAR") && !two.contains("CLAVE1"));
        assert!(get(Some("tres/m")).unwrap_err().contains("caducado"));
        assert!(get(None).unwrap_err().contains("varios proveedores"));
        assert!(get(Some("suelto")).unwrap_err().contains("proveedor/modelo"));
        assert!(get(Some("otro/m")).unwrap_err().contains("otro"));

        // La base de datos de la versión 2 manda sobre el fichero antiguo.
        let db = Connection::open(dir.path().join("opencode.db")).unwrap();
        db.execute_batch(
            r#"CREATE TABLE credential (id, integration_id, label, value, active);
INSERT INTO credential VALUES (1, 'uno', '', '{"type":"key","key":"NUEVA"}', 1);"#,
        )
        .unwrap();
        assert_eq!(get(None).unwrap(), r#"{"uno":{"key":"NUEVA","type":"api"}}"#);
    }
}
