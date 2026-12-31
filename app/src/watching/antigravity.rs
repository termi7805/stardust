use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use stardust_core::{Backend, Problem};

use super::{
    Place, Watching, or_empty,
    splice::{append, parse, remove},
};
use crate::text::{Live, live};

const FILE: &str = "hooks.json";
const NAME: &str = "stardust";
const QUIET: &str = " >/dev/null 2>&1";
const BEFORE: &str = "exec 3<&0; ";
const BEHIND: &str = " <&3 >/dev/null 2>&1 &";
const ARGUMENTS: &str = " hook agy";
const PARENT: &str = " $PPID";
const TIMEOUT: u32 = 2;

struct Event {
    name: &'static str,
    matcher: Option<&'static str>,
    background: bool,
}

const EVENTS: [Event; 4] = [
    Event { name: "PreInvocation", matcher: None, background: true },
    Event { name: "PreToolUse", matcher: Some("*"), background: true },
    Event {
        name: "PostToolUse",
        matcher: Some("^(invoke_subagent|ask_question)$"),
        background: true,
    },
    Event { name: "Stop", matcher: None, background: false },
];

pub struct Antigravity;

impl Place for Antigravity {
    fn backend(&self) -> Backend {
        Backend::Antigravity
    }

    fn starts(&self) -> &'static str {
        "agy -p"
    }

    fn path(&self) -> Result<PathBuf, Problem> {
        Ok(stardust_system::home()?.join(".gemini/config").join(FILE))
    }

    fn read(&self, text: Option<&str>, program: &Path) -> Result<Watching, Live> {
        Ok(match understood(or_empty(text))?.get(NAME) {
            None => Watching::Off,
            Some(own) if *own == wanted(program) => Watching::On,
            Some(_) => Watching::Stale,
        })
    }

    fn note(&self) -> Option<Live> {
        None
    }

    fn warnings(&self, _: &Path, _: Option<&str>) -> Vec<Live> {
        vec![]
    }

    fn added(&self, _: Option<&str>, program: &Path) -> Vec<String> {
        let events = EVENTS.iter().enumerate().map(|(ix, event)| {
            let comma = if ix + 1 < EVENTS.len() { "," } else { "" };
            format!("  {}{comma}", line(event, program))
        });
        let first = format!("\"{NAME}\": {{");
        [first].into_iter().chain(events).chain(["}".to_owned()]).collect()
    }

    fn turned(&self, text: Option<&str>, program: &Path, on: bool) -> Result<Option<String>, Live> {
        let mut now = or_empty(text).to_owned();
        understood(&now)?;
        let root = parse(&now);
        if let Some(ix) = root.children.iter().position(|one| one.key.as_deref() == Some(NAME)) {
            now = remove(&now, &root, ix);
        }
        if on {
            now = append(&now, &parse(&now), &self.added(text, program));
        }
        understood(&now)?;
        Ok(Some(now))
    }
}

fn understood(text: &str) -> Result<Map<String, Value>, Live> {
    let agent = Backend::Antigravity.label();
    let value: Value = serde_json::from_str(text)
        .map_err(|e| live!(watching.not_understood, agent = agent, file = FILE, error = e))?;
    let odd = || live!(watching.odd, agent = agent, file = FILE);
    let Value::Object(all) = value else { return Err(odd()) };
    let twice = parse(text).children.iter().filter(|one| one.key.as_deref() == Some(NAME)).count();
    let known = all.get(NAME).is_none_or(is_ours);
    if known && twice < 2 { Ok(all) } else { Err(odd()) }
}

fn command(event: &Event, program: &Path) -> String {
    let program = program.display().to_string();
    if cfg!(windows) {
        return format!("\"{program}\"{ARGUMENTS}");
    }
    let start = format!("'{}'{ARGUMENTS}{PARENT}", program.replace('\'', r"'\''"));
    match event.background {
        true => format!("{BEFORE}{start}{BEHIND}"),
        false => format!("{start}{QUIET} || :"),
    }
}

fn handler(event: &Event, program: &Path) -> Value {
    json!({ "type": "command", "command": command(event, program), "timeout": TIMEOUT })
}

fn groups(event: &Event, program: &Path) -> Value {
    let handler = handler(event, program);
    match event.matcher {
        Some(matcher) => json!([{ "matcher": matcher, "hooks": [handler] }]),
        None => json!([handler]),
    }
}

fn wanted(program: &Path) -> Value {
    let events = EVENTS.iter().map(|event| (event.name.to_owned(), groups(event, program)));
    Value::Object(events.collect())
}

fn line(event: &Event, program: &Path) -> String {
    let command = Value::from(command(event, program));
    let handler =
        format!("{{ \"type\": \"command\", \"command\": {command}, \"timeout\": {TIMEOUT} }}");
    let inside = match event.matcher {
        Some(matcher) => {
            format!("{{ \"matcher\": {}, \"hooks\": [{handler}] }}", Value::from(matcher))
        }
        None => handler,
    };
    format!("\"{}\": [{inside}]", event.name)
}

fn is_ours(block: &Value) -> bool {
    let Some(block) = block.as_object() else { return false };
    let mut handlers = 0;
    let mut runs_us = |handler: &Value| {
        handlers += 1;
        let command = handler.get("command").and_then(Value::as_str).unwrap_or_default();
        let quote = if cfg!(windows) { '"' } else { '\'' };
        let end = format!("{quote}{ARGUMENTS}");
        let start = command.strip_prefix(BEFORE).unwrap_or(command);
        let program = start.strip_prefix(quote).and_then(|start| start.rsplit_once(&end));
        let Some((program, _)) = program else { return false };
        let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
        name.strip_suffix(".exe").unwrap_or(name) == NAME
    };
    let ours = block.iter().filter(|(event, _)| *event != "enabled").all(|(_, groups)| {
        groups.as_array().is_some_and(|groups| {
            groups.iter().all(|one| match one.get("hooks").and_then(Value::as_array) {
                Some(all) => all.iter().all(&mut runs_us),
                None => runs_us(one),
            })
        })
    });
    ours && handlers > 0
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::Found, *};

    const PROGRAM: &str = "/opt/It's here/stardust";
    const OWN: &str = r#"{
    "lint": {
        "PostToolUse": [{"matcher":"write_file","hooks":[{"type":"command","command":"./lint \"}\""}]}]
    },
    "guard": { "enabled": false, "Stop": [ { "command": "'/x/stardust' hook agy" } ],  "big": 1.10 }
}"#;

    fn at(text: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/hooks.json");
        if let Some(text) = text {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
        (dir, path)
    }

    fn look(path: &Path) -> Found {
        Found::read(&Antigravity, path.into(), PROGRAM.into()).unwrap()
    }

    #[test]
    fn turning_it_on_and_off_leaves_the_file_as_it_was() {
        let crlf = OWN.replace('\n', "\r\n");
        for text in [OWN, &crlf, "{}", "{\"a\":{\"Stop\":[]}}", "{\n  \"a\": {}\n}\n"] {
            let (_dir, path) = at(Some(text));
            assert_eq!(look(&path).watching, Watching::Off, "{text}");
            look(&path).turn(true).unwrap();
            let on = fs::read_to_string(&path).unwrap();
            assert_eq!(look(&path).watching, Watching::On, "{on}");
            let mut after: Map<String, Value> = serde_json::from_str(&on).unwrap();
            assert_eq!(after.remove(NAME), Some(wanted(Path::new(PROGRAM))));
            let before: Map<String, Value> = serde_json::from_str(text).unwrap();
            assert_eq!(after, before);
            look(&path).turn(true).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), on, "otra vez no añade nada");
            look(&path).turn(false).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn what_is_shown_is_what_is_written() {
        let (_dir, path) = at(None);
        look(&path).turn(false).unwrap();
        assert!(!path.exists());
        look(&path).turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let shown: Vec<_> = look(&path).added().iter().map(|line| format!("  {line}")).collect();
        assert_eq!(text, format!("{{\n{}\n}}\n", shown.join("\n")));
    }

    #[test]
    fn an_old_or_disabled_installation_is_noticed_and_repaired() {
        let (_dir, path) = at(Some("{}"));
        Found::read(&Antigravity, path.clone(), "/old/stardust".into())
            .unwrap()
            .turn(true)
            .unwrap();
        assert_eq!(look(&path).watching, Watching::Stale);
        look(&path).turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(look(&path).watching == Watching::On && !text.contains("/old/"));
        let off = text.replacen("\"stardust\": {", "\"stardust\": {\"enabled\": false,", 1);
        fs::write(&path, off).unwrap();
        assert_eq!(look(&path).watching, Watching::Stale);
        look(&path).turn(false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
    }

    #[test]
    fn what_is_not_ours_or_not_understood_is_left_alone() {
        let (_dir, path) = at(None);
        look(&path).turn(true).unwrap();
        let ours = fs::read_to_string(&path).unwrap();
        let mixed = ours.replacen("[{ \"type\"", "[{ \"command\": \"./mine\" }, { \"type\"", 1);
        let block = ours.trim().trim_start_matches('{').trim_end_matches('}');
        let twice = format!("{{{block}}}, {block}}}}}");
        let odd = [
            "[]",
            "{ // nota\n}",
            "{\"stardust\": 1}",
            "{\"stardust\": {}}",
            "{\"stardust\": {\"Stop\": [{\"command\": \"./mine\"}]}}",
            &mixed,
            &twice,
        ];
        for text in odd {
            fs::write(&path, text).unwrap();
            let found = Found::read(&Antigravity, path.clone(), PROGRAM.into());
            assert!(found.is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_commands_never_fail_speak_or_wait() {
        use std::{
            io::Write,
            os::unix::fs::PermissionsExt,
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("stardust");
        let heard = dir.path().join("heard");
        let script = format!(
            "#!/bin/sh\nsleep 1\n{{ echo \"$@\"; cat; }} > '{0}.new'\nmv '{0}.new' '{0}'\n",
            heard.display()
        );
        fs::write(&slow, script).unwrap();
        fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
        let run = |event: &Event, program: &Path| {
            let started = Instant::now();
            let mut child = Command::new("sh")
                .args(["-c", &command(event, program)])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = child.stdin.take().unwrap().write_all(b"{\"a\":1}");
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
            started.elapsed()
        };
        for event in &EVENTS {
            run(event, Path::new(PROGRAM));
            let took = run(event, &slow);
            assert_eq!(took < Duration::from_millis(900), event.background, "{}", event.name);
            let limit = Instant::now() + Duration::from_secs(20);
            while !heard.exists() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(20));
            }
            let text = fs::read_to_string(&heard).unwrap();
            assert_eq!(text, format!("hook agy {}\n{{\"a\":1}}", std::process::id()));
            fs::remove_file(&heard).unwrap();
        }
    }
}
