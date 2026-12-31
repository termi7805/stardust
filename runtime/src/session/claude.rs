use std::{
    cell::{Cell, RefCell},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::Result;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use stardust_core::{Attachment, Engine, Failure, PermissionDecision, PermissionMode, Spent};
use stardust_system::files::peek;

use super::{MAX_ERROR, Place, Provider, SessionEvent, offered, with_paths};
use crate::{
    engines::{self, ClaudePermissions, Launch, usd},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

const SETTINGS: &str = r#"--settings={"cleanupPeriodDays":36500}"#;
const SPENT: &str = "stardust-gastado";
const MAX_SENT: u64 = 20 << 20;
const MAX_PDF: u64 = 4 << 20;
const PDF: &str = "application/pdf";

const HIDDEN: &[&str] = &[
    "/clear",
    "/model",
    "/effort",
    "/fast",
    "/rename",
    "/config",
    "/autocompact",
    "/output-style",
    "/auto-mode-setup",
    "/mcp",
    "/agents",
    "/color",
    "/focus",
    "/heapdump",
    "/reload-plugins",
    "/__remote-workflow",
    "/workflow-launch-exec",
];

const LOST: &[&str] = &[
    "No conversation found with session ID",
    "Error: --resume requires a valid session ID",
    "API Error: 400 due to tool use concurrency issues",
    "Prompt is too long · compacted, but",
];

#[derive(Default)]
pub struct Claude {
    interrupts: u32,
    ask: Cell<bool>,
    spent_usd: Cell<f64>,
    worktree: RefCell<PathBuf>,
    permissions: ClaudePermissions,
}

impl Provider for Claude {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".claude/projects", ".stardust/.claude/projects")]
    }

    fn stays(&self, _mode: PermissionMode) -> bool {
        true
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        mode: PermissionMode,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, mode, &place.told, "")?;
        let args = &mut launch.args;
        args.retain(|arg| arg != "--no-session-persistence");
        for flag in ["--input-format=stream-json", "--include-partial-messages", SETTINGS] {
            if !args.iter().any(|arg| arg == flag) {
                args.push(flag.into());
            }
        }
        args.extend(resume.map(|id| format!("--resume={id}")));
        launch.env.push(("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1".into()));
        launch.env.push(("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1".into()));
        self.ask.set(resume.is_some());
        self.spent_usd.set(0.);
        self.worktree.replace(place.path.clone());
        Ok(launch)
    }

    fn takes(&self, _file: &Attachment) -> bool {
        true
    }

    fn message(&mut self, text: &str, files: &[Attachment]) -> String {
        let said = |text: &str| json!({ "type": "text", "text": text });
        let (mut content, mut others, mut room) = (vec![], vec![], MAX_SENT);
        for file in files {
            let Some((kind, bytes)) = read(&file.path, room, &self.worktree.borrow()) else {
                others.push(file);
                continue;
            };
            room -= bytes.len() as u64;
            content.push(said(&format!("{}:", file.path.display())));
            content.push(json!({
                "type": if kind == PDF { "document" } else { "image" },
                "source": {
                    "type": "base64",
                    "media_type": kind,
                    "data": BASE64_STANDARD.encode(bytes),
                },
            }));
        }
        if !others.is_empty() {
            content.push(said(&with_paths("", others.into_iter())));
        }
        if content.is_empty() || !text.trim().is_empty() {
            content.push(said(text));
        }
        let message = json!({ "type": "user", "message": { "role": "user", "content": content } });
        if !self.ask.take() {
            return format!("{message}\n");
        }
        let spent = json!({
            "type": "control_request",
            "request_id": SPENT,
            "request": { "subtype": "get_usage" },
        });
        format!("{spent}\n{message}\n")
    }

    fn interrupt(&mut self) -> Option<String> {
        self.interrupts += 1;
        let request = json!({
            "type": "control_request",
            "request_id": format!("stardust-{}", self.interrupts),
            "request": { "subtype": "interrupt" },
        });
        Some(format!("{request}\n"))
    }

    fn decide(&mut self, id: &str, decision: PermissionDecision) -> String {
        self.permissions.decide(id, decision);
        self.permissions.output()
    }

    fn deny_pending(&mut self) -> String {
        self.permissions.deny_all();
        self.permissions.output()
    }

    fn reply(&mut self) -> String {
        self.permissions.output()
    }

    fn busy(&self) -> bool {
        self.permissions.has_pending()
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        if let Some((id, tool, detail, allow_session)) = self.permissions.handle(event) {
            return vec![SessionEvent::PermissionRequest { id, tool, detail, allow_session }];
        }
        let response = &event["response"];
        if event["type"] == "control_response" && response["request_id"] == SPENT {
            let total = usd(&response["response"]["session"]["total_cost_usd"]);
            self.spent_usd.set(total.unwrap_or_default());
        }
        let mut events = parse(event);
        for event in &mut events {
            if let SessionEvent::TurnEnded { spent, .. } = event
                && let Some(total) = spent.cost_usd
            {
                spent.cost_usd = Some((total - self.spent_usd.replace(total)).max(0.));
            }
        }
        events
    }

    fn shows_subagents(&self) -> bool {
        true
    }

    fn lost(&self, error: &str) -> bool {
        error.lines().any(|line| LOST.iter().any(|lost| line.starts_with(lost)))
    }

    fn knows_place(&self) -> bool {
        true
    }

    fn hidden(&self) -> &'static [&'static str] {
        HIDDEN
    }

    fn max_kept_mb(&self) -> u64 {
        64
    }
}

fn kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] => Some("image/bmp"),
        [b'%', b'P', b'D', b'F', b'-', ..] => Some(PDF),
        _ => None,
    }
}

fn read(path: &Path, room: u64, worktree: &Path) -> Option<(&'static str, Vec<u8>)> {
    let mut file = peek(path, false).ok()?;
    let moved = path.starts_with(worktree) && path.canonicalize().ok()? != path;
    if moved || !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = vec![];
    file.by_ref().take(16).read_to_end(&mut bytes).ok()?;
    let kind = kind(&bytes)?;
    let max = if kind == PDF { room.min(MAX_PDF) } else { room };
    if file.metadata().ok()?.len() > max {
        return None;
    }
    file.take(max).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some((kind, bytes))
}

fn local(text: &str) -> Option<SessionEvent> {
    let text = text.trim();
    (!text.is_empty()).then(|| SessionEvent::Text(format!("\n\n{}", text::reveal(text))))
}

fn printed(content: &Value) -> Option<&str> {
    let text = content.as_str()?.strip_prefix("<local-command-stdout>")?;
    text.strip_suffix("</local-command-stdout>")
}

fn string(value: &Value, max: usize) -> String {
    text::one_line(value.as_str().unwrap_or_default(), max)
}

fn blocks(event: &Value) -> impl Iterator<Item = &Value> {
    event["message"]["content"].as_array().into_iter().flatten()
}

fn steps(event: &Value) -> impl Iterator<Item = SessionEvent> {
    blocks(event).filter_map(|block| match block["type"].as_str()? {
        "tool_use" => Some(SessionEvent::Step {
            id: string(&block["id"], 100),
            tool: string(&block["name"], 100),
            detail: engines::detail(&block["input"]),
        }),
        "tool_result" => Some(SessionEvent::StepEnded {
            id: string(&block["tool_use_id"], 100),
            failed: block["is_error"] == true,
        }),
        _ => None,
    })
}

fn of_subagent(event: &Value) -> Vec<SessionEvent> {
    let subagent = string(&event["parent_tool_use_id"], 100);
    let asked = match event["type"].as_str() {
        Some("assistant") => false,
        Some("user") => true,
        _ => return vec![],
    };
    let said = blocks(event).filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str());
    let said = said.filter_map(|text| match asked {
        true if event["isSynthetic"] == true => None,
        true => Some(SessionEvent::Asked(text::reveal(text.trim()))),
        false => local(text),
    });
    said.chain(steps(event)).map(|event| event.inside(&subagent)).collect()
}

fn parse(event: &Value) -> Vec<SessionEvent> {
    if event["parent_tool_use_id"].is_string() {
        return of_subagent(event);
    }
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            let commands = event["slash_commands"].as_array().map(|all| {
                let names = all.iter().filter_map(Value::as_str);
                SessionEvent::Commands(offered('/', names.map(|name| (name, None))))
            });
            let mut events = vec![
                SessionEvent::Started { id: string(&event["session_id"], 100) },
                SessionEvent::Model(string(&event["model"], 100)),
            ];
            events.extend(commands);
            events
        }
        Some("stream_event") => match event["event"]["delta"]["text"].as_str() {
            Some(text) => vec![SessionEvent::Text(text::reveal(text))],
            None if event["event"]["content_block"]["type"] == "text" => {
                vec![SessionEvent::Text("\n\n".into())]
            }
            None => vec![],
        },
        Some("assistant")
            if event["message"]["model"] == "<synthetic>" && event["error"].is_null() =>
        {
            blocks(event).filter_map(|b| local(b["text"].as_str()?)).collect()
        }
        Some("assistant") => steps(event).collect(),
        Some("user") => {
            steps(event).chain(printed(&event["message"]["content"]).and_then(local)).collect()
        }
        Some("result") => {
            let failed = event["is_error"] == true || event["subtype"] != "success";
            let reason = event["result"]
                .as_str()
                .or(event["errors"][0].as_str())
                .or(event["subtype"].as_str());
            let error = failed.then(|| {
                Failure::other(text::truncate(text::clean(reason.unwrap_or("?")), MAX_ERROR))
            });
            let tokens = Some(engines::claude_tokens(&event["usage"])).filter(|n| *n > 0);
            let spent = Spent { tokens, cost_usd: usd(&event["total_cost_usd"]) };
            vec![SessionEvent::TurnEnded { spent, error }]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::Backend;

    use super::*;

    #[test]
    fn effort_is_passed_when_starting_and_when_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = Tools::detect().unwrap();
        tools.accounts = dir.path().join("cuentas");
        crate::accounts::save_key(&tools, Backend::Claude, "sk-de-prueba").unwrap();
        let plain = Engine::new(Backend::Claude, None);
        let chosen = plain.clone().with_effort(Some("max"));
        for resume in [None, Some("90e21e43-2429-484e-9402-7b9008603bf7")] {
            let efforts = |engine| {
                let launch = Claude::default()
                    .launch(&tools, engine, PermissionMode::Sandbox, &Place::default(), resume)
                    .unwrap();
                assert!(launch.env.contains(&("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1".into())));
                let resumed = launch.args.iter().any(|arg| arg.starts_with("--resume="));
                assert_eq!(resumed, resume.is_some());
                let efforts = launch.args.into_iter().filter(|arg| arg.contains("effort"));
                efforts.collect::<Vec<_>>()
            };
            assert!(efforts(&plain).is_empty());
            assert_eq!(efforts(&chosen), ["--effort=max"]);
        }
    }

    #[test]
    fn translates_a_turn() {
        let delta = |text: &str| json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}}});
        assert_eq!(parse(&delta("ho\u{202e}la")), [SessionEvent::Text("ho‹U+202E›la".into())]);
        let step = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "repetido"},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]}});
        let expected =
            SessionEvent::Step { id: "t1".into(), tool: "Bash".into(), detail: "ls".into() };
        assert_eq!(parse(&step), [expected]);
        let limit = json!({"type": "result", "subtype": "success", "is_error": true, "result": "You've hit your limit", "total_cost_usd": 0.5});
        let error = Some(Failure::other("You've hit your limit"));
        let spent = Spent { tokens: None, cost_usd: Some(0.5) };
        assert_eq!(parse(&limit), [SessionEvent::TurnEnded { spent, error }]);
    }

    #[cfg(unix)]
    #[test]
    fn images_and_small_pdfs_are_sent_and_the_rest_goes_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (tree, outside) = (base.join("proyecto"), base.join("fuera"));
        for folder in [&tree, &outside] {
            std::fs::create_dir(folder).unwrap();
        }
        let file = |path: PathBuf| Attachment { name: "x".into(), path, bytes: 0 };
        let write = |name: &str, head: &[u8], size: u64| {
            let path = tree.join(name);
            std::fs::write(&path, head).unwrap();
            let whole = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            whole.set_len(size.max(head.len() as u64)).unwrap();
            file(path)
        };
        let png = b"\x89PNG\r\n\x1a\n";
        let sent = [
            (write("a.txt", png, 0), "image", "image/png"),
            (write("b.png", b"\xff\xd8\xff\xe0", 0), "image", "image/jpeg"),
            (write("c", b"GIF89a", 0), "image", "image/gif"),
            (write("d", b"RIFF\x01\0\0\0WEBPVP8 ", 0), "image", "image/webp"),
            (write("f", b"BM\x36\0\0\0\0\0\0\0", 0), "image", "image/bmp"),
            (write("e", b"%PDF-1.7", MAX_PDF), "document", PDF),
        ];
        write("fuera.png", png, 0);
        std::fs::rename(tree.join("fuera.png"), outside.join("x.png")).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("carpeta")).unwrap();
        std::os::unix::fs::symlink(outside.join("x.png"), tree.join("enlace.png")).unwrap();
        let pipe = tree.join("tuberia.png");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let named = [
            write("falsa.bmp", b"BMW es una marca", 0),
            write("vacia.png", b"", 0),
            write("larga.pdf", b"%PDF-1.7", MAX_PDF + 1),
            write("enorme.png", png, MAX_SENT + 1),
            write("no-cabe.png", png, MAX_SENT - MAX_PDF),
            file(tree.join("borrada.png")),
            file(tree.join("carpeta/x.png")),
            file(tree.join("enlace.png")),
            file(tree.clone()),
            file(pipe),
        ];
        let files: Vec<_> = sent.iter().map(|(file, ..)| file).chain(&named).cloned().collect();
        let mut claude = Claude::default();
        claude.worktree.replace(tree);
        assert!(files.iter().all(|file| claude.takes(file)));
        let message: Value = serde_json::from_str(&claude.message("/mio hola", &files)).unwrap();
        let content = message["message"]["content"].as_array().unwrap();
        assert_eq!(content.len(), sent.len() * 2 + 2);
        for (blocks, (file, kind, media)) in content.chunks(2).zip(&sent) {
            assert_eq!(blocks[0]["text"], format!("{}:", file.path.display()));
            assert_eq!(
                (&blocks[1]["type"], &blocks[1]["source"]["media_type"]),
                (&json!(kind), &json!(media))
            );
            let data = blocks[1]["source"]["data"].as_str().unwrap();
            assert!(BASE64_STANDARD.decode(data).unwrap() == std::fs::read(&file.path).unwrap());
        }
        let [paths, text] = &content[sent.len() * 2..] else { panic!() };
        assert_eq!(paths["text"], with_paths("", named.iter()));
        assert_eq!(text["text"], "/mio hola");
        let alone: Value = serde_json::from_str(&claude.message(" ", &files[..1])).unwrap();
        assert_eq!(alone["message"]["content"].as_array().unwrap().len(), 2);
    }

    fn replay(claude: &mut Claude, recording: &str) -> Vec<SessionEvent> {
        recording.lines().flat_map(|l| claude.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn a_resumed_conversation_only_counts_its_own_cost() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/resumed.jsonl");
        let mut claude = Claude::default();
        claude.ask.set(true);
        let first = claude.message("uno", &[]);
        assert!(first.lines().count() == 2 && first.contains("get_usage"));
        assert_eq!(claude.message("dos", &[]).lines().count(), 1);

        let mut events = replay(&mut claude, recording);
        let Some(SessionEvent::TurnEnded { spent, error: None }) = events.pop() else { panic!() };
        let cost_usd = spent.cost_usd.unwrap();
        assert!((cost_usd - 0.84).abs() < 1e-9, "{cost_usd}");
        assert_eq!(spent.tokens, Some(202_000));

        let result = |total: f64| {
            json!({"type": "result", "subtype": "success", "total_cost_usd": total,
                   "usage": {"input_tokens": 3, "output_tokens": 4}})
        };
        for (total, cost) in [(2., 0.32), (2.5, 0.5), (0., 0.)] {
            let events = claude.parse(&result(total));
            let [SessionEvent::TurnEnded { spent, .. }] = events[..] else { panic!() };
            assert_eq!(spent.tokens, Some(7), "los tokens ya son solo los de su turno");
            assert!((spent.cost_usd.unwrap() - cost).abs() < 1e-9, "{spent:?}");
        }
        let id = "toolu_1798128444480351717".to_owned();
        assert_eq!(
            events,
            [
                SessionEvent::Started { id: "90e21e43-2429-484e-9402-7b9008603bf7".into() },
                SessionEvent::Model("claude-opus-5-6".into()),
                SessionEvent::Step {
                    id: id.clone(),
                    tool: "Bash".into(),
                    detail: "echo hecho".into()
                },
                SessionEvent::StepEnded { id, failed: false },
                SessionEvent::Text("\n\n".into()),
                SessionEvent::Text("respuesta ".into()),
                SessionEvent::Text("a ".into()),
                SessionEvent::Text("tool_result:\"hecho\"".into()),
            ]
        );
    }

    #[test]
    fn local_answers_are_shown_once_and_model_answers_are_not_repeated() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/commands.jsonl");
        let mut turns = vec![String::new()];
        for event in replay(&mut Claude::default(), recording) {
            match event {
                SessionEvent::Text(text) => *turns.last_mut().unwrap() += &text,
                SessionEvent::TurnEnded { error, .. } => {
                    turns.last_mut().unwrap().extend(error.map(|e| format!("[{}]", e.raw())));
                    turns.push(String::new());
                }
                _ => {}
            }
        }
        let expected = [
            "\n\n## Context Usage\n\n**Tokens:** 2.3k / 400k (1%)",
            "\n\nGoal set: terminar\n\nrespuesta-modelo-2",
            "\n\nCompacted",
            "[API Error: 400 simulado]",
            "",
        ];
        assert_eq!(turns, expected);
    }

    #[test]
    fn what_a_subagent_does_stays_in_its_own_conversation() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/subagents.jsonl");
        let (mut own, mut inside) = (vec![], std::collections::BTreeMap::<_, Vec<_>>::new());
        for event in replay(&mut Claude::default(), recording) {
            match event {
                SessionEvent::Subagent { id, event } => inside.entry(id).or_default().push(*event),
                event => own.push(event),
            }
        }
        let text = |text: &str| SessionEvent::Text(format!("\n\n{text}"));
        let step = |id: &str, tool: &str, detail: &str| SessionEvent::Step {
            id: id.into(),
            tool: tool.into(),
            detail: detail.into(),
        };
        let ended = |id: &str, failed| SessionEvent::StepEnded { id: id.into(), failed };
        let delegated = |detail| step("toolu_1", "Agent", detail);
        assert_eq!(own, [delegated("Tarea uno"), ended("toolu_1", false)]);
        let expected = [
            SessionEvent::Asked("SUBTAREA uno".into()),
            text("Miro la carpeta."),
            step("toolu_2", "Bash", "echo uno"),
            ended("toolu_2", false),
            text("Pido ayuda."),
            step("toolu_3", "Agent", "Tarea nieta"),
            ended("toolu_3", false),
            text("Informe uno."),
        ];
        assert_eq!(inside["toolu_1"], expected);
        let nested = [
            SessionEvent::Asked("SUBTAREA nieta".into()),
            step("toolu_4", "Bash", "false"),
            ended("toolu_4", true),
            text("Informe nieta."),
        ];
        assert_eq!(inside["toolu_3"], nested);
    }

    #[test]
    fn its_commands_are_offered() {
        let recording = include_str!("../../tests/fixtures/sessions/claude/commands.jsonl");
        let events = replay(&mut Claude::default(), recording);
        let SessionEvent::Commands(all) = &events[2] else { panic!("{events:?}") };
        let has = |name: &str| all.iter().any(|c| c.name == name);
        assert!(["/mio", "/pinta", "/compact", "/context", "/init"].into_iter().all(has));
        assert!(HIDDEN.iter().all(|name| has(name)));
    }

    #[test]
    fn only_a_useless_conversation_is_lost() {
        let mut claude = Claude::default();
        let events =
            replay(&mut claude, include_str!("../../tests/fixtures/sessions/claude/missing.jsonl"));
        let [SessionEvent::TurnEnded { error: Some(error), .. }] = &events[..] else { panic!() };
        let error = &error.raw();
        assert!(claude.lost(error));
        assert!(claude.lost(&format!("Claude Code terminó con código 1\n{error}")));
        for error in [
            "Failed to authenticate. API Error: 401 OAuth token has expired. Please obtain a new token",
            "Not logged in · Please run /login",
            "API Error: Request rejected (429) · This request would exceed your account's rate limit.",
            "API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)",
            "Prompt is too long · automatic compaction failed: rate limit",
            "Claude Code terminó a la fuerza: seguramente superó el límite de memoria\n",
        ] {
            assert!(!claude.lost(error), "{error}");
        }
    }
}
