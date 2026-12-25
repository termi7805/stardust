#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use stardust_core::Backend;
use stardust_runtime::{Tools, accounts, models::list_with};

const KEY: &str = "CLAVE-SECRETA";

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
    script(
        &tools.opencode.path,
        r#"[ "$*" = --version ] && echo 1.19.6 && exit
[ "$*" = "models --verbose" ] || exit 3
if grep -q CLAVE ~/.local/share/opencode/auth.json; then exit 4; fi
for p in opencode openai otro; do
  printf '%s/m-1\n{\n "providerID": "%s", "name": "M 1", "release_date": "2026-01-01"\n}\n' $p $p
done"#,
    );
    let codex = list_with(&tools, Backend::Codex).await.unwrap();
    assert_eq!(codex.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["gpt-7"]);
    let opencode = list_with(&tools, Backend::Opencode).await.unwrap();
    assert_eq!(opencode.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["openai/m-1"]);

    script(
        &tools.opencode.path,
        r#"case $1 in
  --version) echo 'opencode v2.6.7' ;;
  models) [ -e /tmp/listo ] && echo openai/m-2; touch /tmp/listo ;;
  api) [ "$*" = "api model.list --param location[directory]=$HOME" ] || exit 3
    echo '{"data":[{"providerID":"openai","id":"m-2","name":"M 2","capabilities":{"tools":true,
      "output":["text"]},"variants":[{"id":"high"},{"id":"low"}],"time":{"released":0}}]}' ;;
esac"#,
    );
    let opencode = list_with(&tools, Backend::Opencode).await.unwrap();
    assert_eq!(
        (&opencode[0].name[..], &opencode[0].efforts[..]),
        ("openai/m-2", &["low".to_owned(), "high".into()][..])
    );

    tools.antigravity.path = base.join("agy");
    script(
        &tools.antigravity.path,
        r#"[ "$*" = models ] || exit 3
printf 'gemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-low\tGemini Neon (Low)\n'"#,
    );
    assert!(list_with(&tools, Backend::Antigravity).await.is_err());
    accounts::save_key(&tools, Backend::Antigravity, "sk-12345678").unwrap();
    let antigravity = list_with(&tools, Backend::Antigravity).await.unwrap();
    assert_eq!(
        (&antigravity[0].name[..], &antigravity[0].efforts[..]),
        ("gemini-4-neon", &["low".to_owned(), "high".into()][..])
    );

    script(&tools.codex.path, "echo ruido >&2; echo 'sin conexión' >&2; exit 1");
    let error = list_with(&tools, Backend::Codex).await.unwrap_err();
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    let error = stardust_runtime::problem::explain(&error);
    assert!(error.contains("Codex") && error.contains("sin conexión"), "{error}");
}

#[tokio::test]
async fn claude_tells_its_models_without_running_anything() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut tools = Tools::detect().unwrap();
    let missing = dir.path().join("no-existe");
    tools.accounts = missing.clone();
    for program in [&mut tools.claude.path, &mut tools.bwrap, &mut tools.systemd_run] {
        *program = missing.clone();
    }
    let models = list_with(&tools, Backend::Claude).await.unwrap();
    assert!(!missing.exists());
    assert_eq!((&models[0].name[..], &models[0].label[..]), ("", ""));
    assert_eq!(models.iter().filter(|m| m.name.is_empty()).count(), 1);
    assert_eq!(models.iter().filter(|m| !m.older).count(), 5);
    assert_eq!(models.len(), 16);

    let efforts = |name: &str| {
        let model = models.iter().find(|m| m.name == name).unwrap();
        (model.efforts.join(" "), model.default_effort.as_deref())
    };
    let all = || "low medium high xhigh max".to_owned();
    assert_eq!(efforts(""), (all(), Some("medium")));
    assert_eq!(efforts("claude-fable-5-2"), (all(), Some("medium")));
    assert_eq!(efforts("claude-opus-4-7"), (all(), Some("xhigh")));
    assert_eq!(efforts("claude-sonnet-5"), (all(), Some("high")));
    assert_eq!(efforts("claude-opus-4-6"), ("low medium high max".into(), Some("high")));
    assert_eq!(efforts("claude-haiku-4-5"), (String::new(), None));
    for model in &models {
        assert_eq!(model.efforts.is_empty(), model.default_effort.is_none(), "{}", model.name);
    }
}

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
