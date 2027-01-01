use std::{collections::HashSet, ffi::OsString, path::Path};

use anyhow::{Result, ensure};
use serde_json::Value;
use stardust_core::{
    Backend, Engine, Failure, ModeSupport, PermissionDecision, PermissionMode, Problem, Spent,
};

use crate::{
    accounts::{self, Account, Mount},
    acp,
    run::RunEvent,
    sandbox::{ISOLATES, Tools},
    session::{SessionEvent, codex::app_server::AppServer},
    text,
};

pub(crate) use claude::{ClaudePermissions, tokens as claude_tokens};
pub(crate) use codex::tokens as codex_tokens;
pub(crate) use opencode::{config_with_mode as opencode_config, tokens as opencode_tokens};

mod antigravity;
mod claude;
mod codex;
mod opencode;

const MAX_STEPS: usize = 2000;
const MAX_RESULT_LINES: usize = 40;

pub(crate) const ISOLATED: &str = "You work in an isolated Stardust worktree. The .git directory is \
                     read-only: do not commit or change branch; Stardust saves your changes when \
                     you finish.";

#[derive(Default)]
pub struct Launch {
    pub script: Option<&'static str>,
    pub args: Vec<String>,
    pub input: String,
    pub account: Option<Mount>,
    pub files: Vec<(&'static str, Vec<u8>)>,
    pub env: Vec<(&'static str, OsString)>,
    pub long_lived_key: bool,
    pub without_keychain: bool,
    pub shared_session: bool,
    pub(crate) acp: Option<acp::Client>,
    pub(crate) codex_app_server: Option<AppServer>,
}

pub(crate) fn isolates(backend: Backend) -> bool {
    ISOLATES && !(cfg!(target_os = "macos") && backend == Backend::Opencode)
}

pub fn mode_support(tools: &Tools, backend: Backend) -> Vec<ModeSupport> {
    PermissionMode::ALL
        .into_iter()
        .map(|mode| match mode {
            PermissionMode::Sandbox if !ISOLATES => {
                ModeSupport::unsupported(mode, Problem::NoIsolation)
            }
            PermissionMode::Sandbox if accounts::shared(tools, backend) => {
                ModeSupport::unsupported(mode, Problem::SandboxNeedsAccount { tool: backend })
            }
            PermissionMode::Sandbox if !isolates(backend) => {
                ModeSupport::unsupported(mode, Problem::SandboxNotYet { tool: backend })
            }
            PermissionMode::Sandbox => ModeSupport::supported(mode),
            PermissionMode::Ask => ModeSupport::supported(mode),
            PermissionMode::Automatic => match backend {
                Backend::Opencode => ModeSupport::unsupported(mode, Problem::OpencodeNoAutomatic),
                _ => ModeSupport::supported(mode),
            },
            PermissionMode::FullAccess => ModeSupport::supported(mode),
        })
        .collect()
}

pub fn check_mode(tools: &Tools, backend: Backend, mode: PermissionMode) -> Result<()> {
    let support = mode_support(tools, backend).into_iter().find(|s| s.mode == mode);
    if let Some(support) = support
        && !support.available
    {
        return Err(support
            .reason
            .unwrap_or_else(|| {
                Problem::ModeUnsupported { tool: backend, mode, reason: String::new() }.into()
            })
            .into());
    }
    Ok(())
}

pub fn launch(
    tools: &Tools,
    engine: &Engine,
    mode: PermissionMode,
    place: &str,
    prompt: &str,
) -> Result<Launch> {
    check_mode(tools, engine.backend, mode)?;
    configure(tools, engine, mode, place, prompt)
}

pub(crate) fn query(tools: &Tools, backend: Backend) -> Result<Launch> {
    let mode = match accounts::shared(tools, backend) {
        true => PermissionMode::Ask,
        false => PermissionMode::Sandbox,
    };
    configure(tools, &Engine::new(backend, None), mode, "", "")
}

pub(crate) fn configure(
    tools: &Tools,
    engine: &Engine,
    mode: PermissionMode,
    place: &str,
    prompt: &str,
) -> Result<Launch> {
    installed(tools, engine.backend)?;
    match engine.backend {
        Backend::Claude => claude::launch(tools, engine, mode, place, prompt),
        Backend::Codex => codex::launch(tools, engine, mode, place, prompt),
        Backend::Opencode => opencode::launch(&tools.opencode_keys, engine, mode, place, prompt),
        Backend::Antigravity => antigravity::launch(tools, engine, mode, place, prompt),
    }
}

pub fn check(tools: &Tools, backend: Backend) -> Result<()> {
    match backend {
        Backend::Opencode => {
            installed(tools, backend)?;
            opencode::providers(&tools.opencode_keys)?;
        }
        Backend::Claude | Backend::Codex | Backend::Antigravity => {
            launch(tools, &Engine::new(backend, None), PermissionMode::FullAccess, "", "")?;
        }
    }
    Ok(())
}

pub fn check_session(tools: &Tools, backend: Backend) -> Result<()> {
    check(tools, backend)?;
    match backend {
        Backend::Opencode => {
            ensure!(!key_providers(tools)?.is_empty(), Problem::OpencodeNeedsKey);
        }
        Backend::Claude | Backend::Codex | Backend::Antigravity => {}
    }
    Ok(())
}

pub(crate) fn key_providers(tools: &Tools) -> Result<HashSet<String>> {
    installed(tools, Backend::Opencode)?;
    let all = opencode::providers(&tools.opencode_keys)?;
    Ok(all.into_iter().filter(|(_, a)| a["type"] == "api").map(|(provider, _)| provider).collect())
}

fn enter(tools: &Tools, backend: Backend, launch: Launch) -> Result<Launch> {
    let mut launch = launch;
    match accounts::open(tools, backend)? {
        Account::Session(mount) => launch.account = Some(mount),
        Account::Shared => {
            launch.env.retain(|(name, _)| !accounts::CLAUDE_FOLDERS.contains(name));
            launch.args.extend([accounts::NO_SETTINGS, accounts::KEEP_HISTORY].map(Into::into));
            (launch.shared_session, launch.without_keychain) = (true, false);
        }
        Account::Key(variable, key) => {
            launch.env.push((variable, key));
            launch.long_lived_key = true;
        }
    }
    Ok(launch)
}

fn installed(tools: &Tools, backend: Backend) -> Result<()> {
    ensure!(tools.program(backend).path.exists(), Problem::NotInstalled { tool: backend });
    Ok(())
}

pub(crate) fn in_checkout(trees: &Path) -> String {
    format!(
        "You work directly in the user's folder and branch, where there may be uncommitted changes \
         of theirs: do not discard or rewrite them. Commit or change branch only if they ask you \
         to. Work here unless the task needs a separate worktree or they ask you for one; in that \
         case create it yourself with git worktree add in {}/<name>, the only place outside this \
         folder where you can write. The git settings and hooks are read-only.",
        trees.display()
    )
}

pub(crate) fn with_place(place: &str, prompt: &str) -> String {
    format!("{place}\n\n{prompt}")
}

pub(crate) fn rejects_session(tool: Backend, error: &str) -> bool {
    matches!(explain(tool, error), Some(Problem::SessionExpired { .. }))
}

pub(crate) fn rejects_model(tool: Backend, error: &Failure) -> bool {
    let unusable = |problem: &Problem| {
        matches!(
            problem,
            Problem::ModelNeedsProvider
                | Problem::SeveralProviders
                | Problem::NoProviderKey { .. }
                | Problem::OpencodeAccountOnly { .. }
        )
    };
    let raw = error.raw().to_lowercase();
    let effort = raw.contains("variant unavailable")
        || raw.contains("effort") && (raw.contains("support") || raw.contains("invalid value"));
    let unknown = matches!(explain(tool, &raw), Some(Problem::UnknownModel { .. }));
    error.has(unusable) || unknown || effort
}

#[derive(Default)]
struct Progress {
    log: String,
    events: Vec<RunEvent>,
    open: HashSet<String>,
    steps: usize,
    result: Option<Result<String, String>>,
}

impl Progress {
    fn say(&mut self, text: &str) {
        self.log.push_str(text);
        self.log.push('\n');
    }

    fn speak(&mut self, text: &str) {
        self.say(text);
        let text = text::reveal(text.trim());
        if !text.is_empty() {
            self.events.push(RunEvent::Text(text));
        }
    }

    fn model(&mut self, model: &Value) {
        if let Some(model) = model.as_str() {
            let model = text::one_line(model, 100);
            self.say(&format!("modelo: {model}"));
            self.events.push(RunEvent::Model(model));
        }
    }

    fn is_open(&self, id: &str) -> bool {
        self.open.contains(&text::one_line(id, 100))
    }

    fn start(&mut self, id: &str, tool: &str, input: &Value) {
        let (id, tool) = (text::one_line(id, 100), text::one_line(tool, 100));
        let detail = detail(input);
        self.say(&format!("▶ {tool}: {detail}"));
        if self.steps < MAX_STEPS && self.open.insert(id.clone()) {
            self.steps += 1;
            self.events.push(RunEvent::StepStarted { id, tool, detail });
        }
    }

    fn follow(&mut self, subagents: Vec<SessionEvent>) {
        for event in subagents {
            match event {
                SessionEvent::Step { id, tool, detail } => self.start(&id, &tool, &detail.into()),
                SessionEvent::StepEnded { id, failed } => self.end(&id, "", failed),
                _ => {}
            }
        }
    }

    fn end(&mut self, id: &str, output: &str, failed: bool) {
        let mut lines = output.lines();
        for line in lines.by_ref().take(MAX_RESULT_LINES) {
            self.say(&format!("  {} {line}", if failed { '✗' } else { '│' }));
        }
        let hidden = lines.count();
        if hidden > 0 {
            self.say(&format!("  │ … {hidden} líneas más"));
        }
        let id = text::one_line(id, 100);
        if self.open.remove(&id) {
            self.events.push(RunEvent::StepEnded { id, failed });
        }
    }

    fn spent(&mut self, tokens: Option<u64>, cost_usd: Option<f64>) {
        self.events.push(RunEvent::Spent(Spent { tokens, cost_usd }));
    }

    fn succeed(&mut self, text: &str) {
        self.finish(Ok(text.trim().to_owned()));
    }

    fn fail(&mut self, error: &str) {
        let error = text::truncate(text::clean(error.trim()), 2000);
        self.say(&format!("✗ {error}"));
        self.finish(Err(error));
    }

    fn permission_request(
        &mut self,
        id: String,
        tool: String,
        detail: String,
        allow_session: bool,
    ) {
        self.events.push(RunEvent::PermissionRequest { id, tool, detail, allow_session });
    }

    fn finish(&mut self, result: Result<String, String>) {
        let failed = result.is_err();
        self.events.extend(self.open.drain().map(|id| RunEvent::StepEnded { id, failed }));
        self.result = Some(result);
    }
}

trait Parser: Send {
    fn event(&mut self, event: &Value, progress: &mut Progress);

    fn told(&mut self, _told: &Value, _progress: &mut Progress) {}

    fn decide(&mut self, _id: &str, _decision: PermissionDecision) -> bool {
        false
    }

    fn deny_pending(&mut self) {}

    fn reply(&mut self) -> String {
        String::new()
    }

    fn listening(&self) -> bool {
        false
    }
}

pub struct Stream {
    backend: Backend,
    parser: Box<dyn Parser>,
    progress: Progress,
}

impl Stream {
    pub(crate) fn new(
        backend: Backend,
        acp: Option<acp::Client>,
        codex_app_server: Option<AppServer>,
    ) -> Self {
        let parser: Box<dyn Parser> = match backend {
            Backend::Claude => Box::new(claude::Events::default()),
            Backend::Codex => Box::new(codex::Events::new(codex_app_server)),
            Backend::Opencode => Box::new(opencode::Events::new(acp)),
            Backend::Antigravity => Box::new(antigravity::Events::new(acp)),
        };
        Self { backend, parser, progress: Progress::default() }
    }

    pub fn decide(&mut self, id: &str, decision: PermissionDecision) -> bool {
        self.parser.decide(id, decision)
    }

    pub fn deny_pending(&mut self) {
        self.parser.deny_pending();
    }

    pub fn line(&mut self, line: &[u8]) -> (String, Vec<RunEvent>) {
        match serde_json::from_slice::<Value>(line) {
            Ok(event) => self.parser.event(&event, &mut self.progress),
            Err(_) if !line.trim_ascii().is_empty() => {
                self.progress.say(&String::from_utf8_lossy(line));
            }
            Err(_) => {}
        }
        self.news()
    }

    pub fn told(&mut self, told: &Value) -> (String, Vec<RunEvent>) {
        self.parser.told(told, &mut self.progress);
        self.news()
    }

    fn news(&mut self) -> (String, Vec<RunEvent>) {
        (std::mem::take(&mut self.progress.log), std::mem::take(&mut self.progress.events))
    }

    pub fn reply(&mut self) -> String {
        self.parser.reply()
    }

    pub fn listening(&self) -> bool {
        self.parser.listening()
    }

    pub fn outcome(self, code: Option<i32>, tail: &str) -> Result<String> {
        let tool = self.backend;
        let failed = |raw: &str, problem: Failure| match explain(tool, raw) {
            Some(cause) => Err(problem.under(cause).into()),
            None => Err(problem.into()),
        };
        match self.progress.result {
            Some(Ok(text)) if code == Some(0) => Ok(text),
            Some(Err(error)) => failed(&error, Failure::other(error.as_str())),
            result => {
                let (silent, tail) = (result.is_none(), tail.to_owned());
                failed(&tail, Problem::ToolEnded { tool, code, silent, tail: tail.clone() }.into())
            }
        }
    }
}

pub(crate) fn limited(tool: Backend, error: Failure) -> Failure {
    let limit = Problem::UsageLimit { tool };
    if !error.is_limit() && explain(tool, &error.raw()).as_ref() == Some(&limit) {
        error.under(limit)
    } else {
        error
    }
}

fn explain(tool: Backend, error: &str) -> Option<Problem> {
    let error = error.to_lowercase();
    let has = |list: &[&str]| list.iter().any(|s| error.contains(s));
    let code = |code: &str| error.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == code);
    if tool == Backend::Codex
        && error.contains("app-server")
        && has(&["unrecognized subcommand", "unknown command", "unexpected argument"])
    {
        return Some(Problem::CodexNeedsAppServer);
    }
    if has(&[
        "invalid model",
        "unknown model",
        "model unavailable",
        "model_not_found",
        "issue with the selected model",
        "not recognized as a known model",
        "model is not supported",
    ]) {
        Some(Problem::UnknownModel { tool })
    } else if code("429")
        || has(&[
            "usage limit",
            "hit your limit",
            "rate limit",
            "out of credits",
            "quota",
            "resource_exhausted",
        ])
    {
        Some(Problem::UsageLimit { tool })
    } else if code("401")
        || has(&[
            "authentication_error",
            "oauth",
            "/login",
            "not logged in",
            "authentication required",
            "authentication failed",
            "unauthenticated",
            "unauthorized",
            "invalid api key",
        ])
    {
        Some(Problem::SessionExpired { tool })
    } else {
        None
    }
}

const MAX_ASKED: usize = 1900;
const MAIN_KEYS: [&str; 11] = [
    "command",
    "CommandLine",
    "file_path",
    "filePath",
    "path",
    "Path",
    "pattern",
    "url",
    "query",
    "description",
    "prompt",
];

pub(crate) fn asked(input: &Value) -> String {
    let Some(fields) = input.as_object() else {
        return whole(input.as_str().unwrap_or(&input.to_string()));
    };
    let main = MAIN_KEYS.iter().find(|key| input[**key].is_string());
    let mut rest: Vec<_> = fields
        .iter()
        .filter(|(key, _)| main != Some(&key.as_str()) && *key != "description")
        .map(|(key, value)| match value.as_str() {
            Some(text) if text.contains('\n') => format!("{key}:\n{text}"),
            Some(text) => format!("{key}: {text}"),
            None => format!("{key}: {value}"),
        })
        .collect();
    rest.sort_by_key(String::len);
    let main = main.and_then(|key| input[*key].as_str()).map(str::to_owned);
    let lines: Vec<_> = main.into_iter().chain(rest).collect();
    whole(&if lines.is_empty() { input.to_string() } else { lines.join("\n") })
}

pub(crate) fn whole(text: &str) -> String {
    let mut text = text::clean(text.trim_end());
    if text.len() > MAX_ASKED {
        let cut = text.floor_char_boundary(MAX_ASKED);
        let rest = text[cut..].chars().count();
        text.truncate(cut);
        text.push_str(&format!("… [+{rest}]"));
    }
    text
}

fn main_text(input: &Value) -> Option<&str> {
    MAIN_KEYS.iter().find_map(|key| input[key].as_str()).or(input.as_str())
}

pub(crate) fn detail(input: &Value) -> String {
    if let (Some(role), Some(prompt)) = (input["Role"].as_str(), input["Prompt"].as_str()) {
        return text::one_line(&format!("{role}: {prompt}"), 200);
    }
    match main_text(input) {
        Some(text) => text::one_line(text, 200),
        None => text::one_line(&input.to_string(), 200),
    }
}

pub(crate) fn usd(value: &Value) -> Option<f64> {
    value.as_f64().filter(|cost| cost.is_finite()).map(|cost| cost.max(0.))
}

fn sum(usage: &Value, keys: &[&str]) -> u64 {
    keys.iter().filter_map(|key| usage[key].as_u64()).fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_request_shows_every_field_that_matters() {
        let edit = json!({ "file_path": "src/a.rs", "old_string": "a\nb", "new_string": "c" });
        assert_eq!(asked(&edit), "src/a.rs\nnew_string: c\nold_string:\na\nb");
        let bash = json!({ "command": "ls", "description": "Lista", "timeout": 9 });
        assert_eq!(asked(&bash), "ls\ntimeout: 9");
        assert_eq!(asked(&json!({ "command": "ls" })), "ls");
        assert_eq!(asked(&json!("hola")), "hola");
        assert!(asked(&json!({ "file_path": "a", "content": "x".repeat(5000) })).ends_with(']'));
    }

    #[test]
    fn a_usage_limit_is_told_apart_however_the_agent_says_it() {
        let tool = Backend::Codex;
        for raw in [
            "You've hit your usage limit.",
            "You've hit your limit · resets 3pm",
            "Request rejected (429)",
            "rate limit reached",
            "Your workspace is out of credits",
            "You have exhausted your quota on this model.",
            "RESOURCE_EXHAUSTED",
        ] {
            let limited = limited(tool, Failure::other(raw));
            assert!(limited.is_limit(), "{raw}");
            assert_eq!(super::limited(tool, limited.clone()), limited);
        }
        for raw in ["fetch failed", "puerto 4290 ocupado", "not logged in"] {
            assert_eq!(limited(tool, Failure::other(raw)), Failure::other(raw));
        }
    }

    #[cfg(unix)]
    #[test]
    fn each_agent_is_launched_with_its_own_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let found = Tools::detect().unwrap();
        let names = Backend::ALL.map(|b| found.program(b).path.file_name().unwrap().to_owned());
        assert_eq!(names, ["claude", "codex", "agy", "opencode"]);
        let tools = Tools::simulated(dir.path());
        std::fs::write(&tools.opencode_keys, r#"{"a":{"type":"api","key":"CLAVE"}}"#).unwrap();
        for backend in [Backend::Claude, Backend::Antigravity] {
            assert!(check(&tools, backend).is_err());
            accounts::save_key(&tools, backend, "sk-12345678").unwrap();
        }
        accounts::login(&tools, Backend::Codex, &[]).unwrap();
        std::fs::write(tools.accounts.join("codex/auth.json"), "x").unwrap();
        for (backend, common, model, effort, envs) in [
            (
                Backend::Claude,
                "--print --output-format=stream-json --verbose \
                 --permission-mode=bypassPermissions --strict-mcp-config \
                 --no-session-persistence --no-chrome --append-system-prompt=sitio",
                " --model=a/m",
                " --effort=high",
                &[
                    "CLAUDE_CONFIG_DIR",
                    "ANTHROPIC_CONFIG_DIR",
                    "ENABLE_CLAUDEAI_MCP_SERVERS",
                    "DISABLE_AUTOUPDATER",
                    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
                    "ANTHROPIC_API_KEY",
                ][..],
            ),
            (
                Backend::Codex,
                "exec --json --color=never --skip-git-repo-check --ephemeral \
                 --ignore-user-config --ignore-rules --dangerously-bypass-approvals-and-sandbox",
                " --model=a/m",
                " --config=model_reasoning_effort=\"high\"",
                &["CODEX_SQLITE_HOME"],
            ),
            (
                Backend::Opencode,
                "run --standalone --archived --format=json --auto",
                " --model=a/m",
                "#high",
                &["OPENCODE_DISABLE_AUTOUPDATE"],
            ),
            (
                Backend::Antigravity,
                "acp --dangerously-skip-permissions",
                "",
                "",
                &["AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "GEMINI_API_KEY"],
            ),
        ] {
            check(&tools, backend).unwrap();
            check_session(&tools, backend).unwrap();
            let end = match backend {
                Backend::Codex => " -",
                Backend::Opencode => " --print-logs --log-level=error",
                Backend::Claude | Backend::Antigravity => "",
            };
            for (engine, expected) in [
                (Engine::new(backend, None), format!("{common}{end}")),
                (Engine::new(backend, Some("a/m")), format!("{common}{model}{end}")),
                (
                    Engine::new(backend, Some("a/m")).with_effort(Some("high")),
                    format!("{common}{model}{effort}{end}"),
                ),
            ] {
                let launch =
                    configure(&tools, &engine, PermissionMode::Sandbox, "sitio", "hola").unwrap();
                assert_eq!(launch.args.join(" "), expected);
                assert!(launch.env.iter().map(|(name, _)| name).eq(envs), "{:?}", launch.env);
                assert_eq!(launch.account.is_some(), backend == Backend::Codex);
                assert_eq!(launch.long_lived_key, backend != Backend::Codex);
            }
        }

        let claude_ask =
            launch(&tools, &Engine::new(Backend::Claude, None), PermissionMode::Ask, "p", "hi")
                .unwrap();
        assert!(claude_ask.args.contains(&"--permission-mode=default".into()));
        assert!(claude_ask.args.contains(&"--permission-prompt-tool=stdio".into()));
        let claude_auto = launch(
            &tools,
            &Engine::new(Backend::Claude, None),
            PermissionMode::Automatic,
            "p",
            "hi",
        )
        .unwrap();
        assert!(claude_auto.args.contains(&"--permission-mode=auto".into()));
        assert!(claude_auto.args.contains(&"--permission-prompt-tool=stdio".into()));

        let codex_ask =
            launch(&tools, &Engine::new(Backend::Codex, None), PermissionMode::Ask, "p", "hi")
                .unwrap();
        assert_eq!(codex_ask.args, ["app-server"]);
        assert!(codex_ask.codex_app_server.is_some());

        let oc_ask = launch(
            &tools,
            &Engine::new(Backend::Opencode, Some("a/m")),
            PermissionMode::Ask,
            "p",
            "hi",
        )
        .unwrap();
        assert_eq!(oc_ask.args, ["acp", "--print-logs", "--log-level=error"]);
        assert!(oc_ask.acp.is_some());
        let oc_auto = launch(
            &tools,
            &Engine::new(Backend::Opencode, Some("a/m")),
            PermissionMode::Automatic,
            "p",
            "hi",
        );
        assert!(oc_auto.is_err());

        let agy_ask = launch(
            &tools,
            &Engine::new(Backend::Antigravity, None),
            PermissionMode::Ask,
            "p",
            "hi",
        )
        .unwrap();
        assert_eq!(agy_ask.args, ["acp", "--mode=accept-edits"]);
        let agy_auto = launch(
            &tools,
            &Engine::new(Backend::Antigravity, None),
            PermissionMode::Automatic,
            "p",
            "hi",
        )
        .unwrap();
        assert_eq!(agy_auto.args, ["acp", "--mode=auto"]);
    }

    pub fn replay(
        backend: Backend,
        lines: &str,
        code: Option<i32>,
    ) -> (Result<String>, String, Vec<RunEvent>) {
        replay_in(Stream::new(backend, None, None), lines, code)
    }

    pub fn replay_in(
        mut stream: Stream,
        lines: &str,
        code: Option<i32>,
    ) -> (Result<String>, String, Vec<RunEvent>) {
        let (mut log, mut events) = (String::new(), vec![]);
        for line in lines.lines() {
            let (text, new) = stream.line(line.as_bytes());
            log.push_str(&text);
            events.extend(new);
        }
        (stream.outcome(code, &log), log, events)
    }

    pub fn steps(events: &[RunEvent]) -> Vec<String> {
        let step = |event: &RunEvent| match event {
            RunEvent::StepStarted { tool, .. } => Some(format!("+{tool}")),
            RunEvent::StepEnded { failed: false, .. } => Some("ok".into()),
            RunEvent::StepEnded { .. } => Some("mal".into()),
            _ => None,
        };
        events.iter().filter_map(step).collect()
    }
}
