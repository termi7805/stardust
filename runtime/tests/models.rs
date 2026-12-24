//! La lista de modelos, leída en el sandbox real. Las herramientas se sustituyen por scripts.

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use stardust_core::Backend;
use stardust_runtime::{Tools, accounts, models::list_with};

const KEY: &str = "CLAVE-SECRETA";

/// Equipo con sesión de clave de API en Codex y OpenCode.
fn tools(base: &Path) -> Tools {
    let mut tools = Tools::detect().unwrap();
    tools.accounts = base.join("cuentas");
    tools.codex.path = "/bin/true".into();
    accounts::login(&tools, Backend::Codex, &[]).unwrap();
    fs::write(tools.accounts.join("codex/auth.json"), KEY).unwrap();
    tools.opencode_keys = base.join("opencode.json");
    let accounts = format!(
        r#"{{"openai":{{"type":"api","key":"{KEY}"}},"otro":{{"type":"oauth","access":"{KEY}"}}}}"#
    );
    fs::write(&tools.opencode_keys, accounts).unwrap();
    tools
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn each_tool_tells_its_models() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = dir.path().canonicalize().unwrap();
    let mut tools = tools(&base);
    tools.codex.path = base.join("codex");
    tools.opencode.path = base.join("opencode");
    script(
        &tools.codex.path,
        r#"[ "$*" = "debug models" ] && grep -q CLAVE ~/.codex/auth.json || exit 3
echo '{"models":[{"slug":"gpt-7","display_name":"GPT-7","visibility":"list","priority":1},
{"slug":"--malo","display_name":"Malo","visibility":"list","priority":2}]}'"#,
    );
    // No recibe las claves, y los modelos de quien no tiene cuenta no se ofrecen.
    script(
        &tools.opencode.path,
        r#"[ "$*" = "models --verbose" ] || exit 3
if grep -q CLAVE ~/.local/share/opencode/auth.json; then exit 4; fi
for p in opencode openai otro; do
  printf '%s/m-1\n{\n "providerID": "%s", "name": "M 1", "release_date": "2026-01-01"\n}\n' $p $p
done"#,
    );
    let codex = list_with(&tools, Backend::Codex).await.unwrap();
    assert_eq!(codex.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["gpt-7"]);
    let opencode = list_with(&tools, Backend::Opencode).await.unwrap();
    assert_eq!(opencode.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["openai/m-1"]);

    script(&tools.codex.path, "echo ruido >&2; echo 'sin conexión' >&2; exit 1");
    let error = list_with(&tools, Backend::Codex).await.unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("Codex") && error.contains("sin conexión"), "{error}");
    assert!(list_with(&tools, Backend::Claude).await.is_err());
}

/// Con los programas de verdad y claves falsas: `CODEX=… OPENCODE=… cargo test -- --ignored`.
#[tokio::test]
#[ignore = "necesita Codex y OpenCode"]
async fn the_real_programs_tell_their_models() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut tools = tools(dir.path());
    tools.codex.path = std::env::var_os("CODEX").unwrap().into();
    tools.opencode.path = std::env::var_os("OPENCODE").unwrap().into();
    for backend in [Backend::Codex, Backend::Opencode] {
        let started = std::time::Instant::now();
        let models = list_with(&tools, backend).await.unwrap();
        println!("{} en {:?}", backend.label(), started.elapsed());
        for model in &models {
            println!("  {}{} ({})", if model.older { "- " } else { "" }, model.label, model.name);
        }
        assert!(models.iter().any(|m| !m.older) && models.iter().any(|m| m.older));
    }
}
