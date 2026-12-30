use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    launch,
    text::{LINE_CHARS, Live, clean, live, short_path},
};

mod splice;

use splice::{Node, append, parse, remove};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const QUIET: &str = " hook >/dev/null 2>&1 || :";
const WAITS: &str =
    "permission_prompt|idle_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input";
const EVENTS: [(&str, Option<&str>, bool); 9] = [
    ("SessionStart", None, true),
    ("UserPromptSubmit", None, true),
    ("PreToolUse", None, true),
    ("SubagentStart", None, true),
    ("SubagentStop", None, true),
    ("Notification", Some(WAITS), true),
    ("Stop", None, false),
    ("StopFailure", None, false),
    ("SessionEnd", None, false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watching {
    Off,
    On,
    Stale,
}

#[derive(Clone, Debug)]
pub struct Found {
    path: PathBuf,
    program: PathBuf,
    before: Option<String>,
    pub watching: Watching,
    pub muted: bool,
}

pub fn find() -> Result<Found, Live> {
    let folder = match env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            stardust_system::home().map_err(|e| live!(watching.unread, error = e))?.join(".claude")
        }
    };
    Found::read(folder.join("settings.json"), launch::beside("stardust")?)
}

impl Found {
    fn read(path: PathBuf, program: PathBuf) -> Result<Self, Live> {
        let before = read(&path).map_err(|e| live!(watching.unread, error = e))?;
        let text = or_empty(before.as_deref());
        let value = understood(text)?;
        let ours = handlers(&value);
        let wanted: Vec<_> = EVENTS
            .iter()
            .map(|event| (event.0.to_owned(), event.1.map(Into::into), handler(event, &program)))
            .collect();
        let watching = match ours.len() {
            0 => Watching::Off,
            _ if ours.len() == wanted.len() && wanted.iter().all(|one| ours.contains(one)) => {
                Watching::On
            }
            _ => Watching::Stale,
        };
        let muted = value.get("disableAllHooks") == Some(&Value::Bool(true));
        Ok(Self { path, program, before, watching, muted })
    }

    pub fn shown_path(&self) -> String {
        clean(&short_path(&self.path), LINE_CHARS)
    }

    pub fn added(&self) -> Vec<String> {
        let text = or_empty(self.before.as_deref());
        let has = parse(text).member("hooks").is_some();
        let events = EVENTS.iter().enumerate().map(|(ix, event)| {
            let comma = if !has && ix + 1 < EVENTS.len() { "," } else { "" };
            format!("{}{comma}", event_line(event, &self.program))
        });
        match has {
            true => events.collect(),
            false => {
                let inside = events.map(|line| format!("  {line}"));
                let first = "\"hooks\": {".to_owned();
                [first].into_iter().chain(inside).chain(["}".to_owned()]).collect()
            }
        }
    }

    pub fn turn(&self, on: bool) -> Result<(), Live> {
        let mut text = cleared(or_empty(self.before.as_deref()));
        if on {
            text = filled(text, &self.program);
        }
        understood(&text)?;
        if self.before.as_deref() == Some(&text) || (!on && self.before.is_none()) {
            return Ok(());
        }
        self.write(&text)
    }

    fn write(&self, text: &str) -> Result<(), Live> {
        let failed = |e: io::Error| live!(watching.unwritten, error = e);
        let real = match fs::canonicalize(&self.path) {
            Ok(real) => real,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !self.path.is_symlink() => {
                self.path.clone()
            }
            Err(e) => return Err(failed(e)),
        };
        let folder = real.parent().expect("la ruta tiene carpeta");
        fs::create_dir_all(folder).map_err(failed)?;
        let new = tempfile::Builder::new().prefix(".settings-").tempfile_in(folder);
        let new = new.map_err(failed)?;
        fs::write(new.path(), text).map_err(failed)?;
        if let Ok(meta) = fs::metadata(&real) {
            if meta.permissions().readonly() {
                return Err(failed(io::ErrorKind::PermissionDenied.into()));
            }
            fs::set_permissions(new.path(), meta.permissions()).map_err(failed)?;
        }
        new.as_file().sync_all().map_err(failed)?;
        if read(&self.path).map_err(failed)? != self.before {
            return Err(live!(watching.changed));
        }
        new.persist(&real).map_err(|e| failed(e.error))?;
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    match text.len() as u64 > MAX_BYTES {
        true => Err(io::ErrorKind::FileTooLarge.into()),
        false => Ok(Some(text)),
    }
}

fn or_empty(text: Option<&str>) -> &str {
    text.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n")
}

fn understood(text: &str) -> Result<Value, Live> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| live!(watching.not_understood, error = e))?;
    let odd = || live!(watching.odd);
    let hooks = match value.as_object().ok_or_else(odd)?.get("hooks") {
        Some(hooks) => hooks.as_object().ok_or_else(odd)?,
        None => return Ok(value),
    };
    let well = |groups: &Value| {
        groups.as_array().is_some_and(|groups| {
            groups.iter().all(|group| group.get("hooks").is_some_and(Value::is_array))
        })
    };
    if EVENTS.iter().filter_map(|(event, ..)| hooks.get(*event)).all(well) {
        Ok(value)
    } else {
        Err(odd())
    }
}

fn handler((_, _, background): &(&str, Option<&str>, bool), program: &Path) -> Value {
    let program = program.display().to_string();
    let mut handler = json!({ "type": "command" });
    let fields = handler.as_object_mut().expect("es un objeto");
    if cfg!(windows) {
        fields.insert("command".into(), program.into());
        fields.insert("args".into(), json!(["hook"]));
    } else {
        let quoted = format!("'{}'", program.replace('\'', r"'\''"));
        fields.insert("command".into(), format!("{quoted}{QUIET}").into());
    }
    match background {
        true => fields.insert("async".into(), true.into()),
        false => fields.insert("timeout".into(), 2.into()),
    };
    handler
}

fn is_ours(handler: &Value) -> bool {
    let Some(command) = handler.get("command").and_then(Value::as_str) else { return false };
    let quoted = command.strip_suffix(QUIET).and_then(|path| path.strip_prefix('\''));
    let program = match quoted.and_then(|path| path.strip_suffix('\'')) {
        Some(path) => path,
        None if handler.get("args") == Some(&json!(["hook"])) => command,
        None => return false,
    };
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    name.strip_suffix(".exe").unwrap_or(name) == "stardust"
}

fn handlers(value: &Value) -> Vec<(String, Option<String>, Value)> {
    let events = value.get("hooks").and_then(Value::as_object).into_iter().flatten();
    let groups = events.flat_map(|(event, groups)| {
        groups.as_array().into_iter().flatten().map(move |group| (event, group))
    });
    let ours = groups.flat_map(|(event, group)| {
        let matcher = group.get("matcher").and_then(Value::as_str).map(str::to_owned);
        let all = group.get("hooks").and_then(Value::as_array).into_iter().flatten();
        all.filter(|handler| is_ours(handler))
            .map(move |handler| (event.clone(), matcher.clone(), handler.clone()))
    });
    ours.collect()
}

fn group_line(event: &(&str, Option<&str>, bool), program: &Path) -> String {
    let handler = handler(event, program);
    let known = ["type", "command", "args", "async", "timeout"];
    let fields = known.iter().filter_map(|key| Some(format!("\"{key}\": {}", handler.get(key)?)));
    let fields = fields.collect::<Vec<_>>().join(", ");
    let matcher = event.1.map(|matcher| format!("\"matcher\": \"{matcher}\", "));
    format!("{{ {}\"hooks\": [{{ {fields} }}] }}", matcher.unwrap_or_default())
}

fn event_line(event: &(&str, Option<&str>, bool), program: &Path) -> String {
    format!("\"{}\": [{}]", event.0, group_line(event, program))
}

fn filled(mut text: String, program: &Path) -> String {
    for event in &EVENTS {
        let root = parse(&text);
        text = match root.member("hooks") {
            None => {
                let line = format!("  {}", event_line(event, program));
                append(&text, &root, &["\"hooks\": {".to_owned(), line, "}".to_owned()])
            }
            Some(hooks) => match hooks.member(event.0) {
                None => append(&text, hooks, &[event_line(event, program)]),
                Some(groups) => append(&text, groups, &[group_line(event, program)]),
            },
        };
    }
    text
}

fn cleared(text: &str) -> String {
    let mut text = text.to_owned();
    while let Some(shorter) = without_one(&text) {
        text = shorter;
    }
    text
}

fn without_one(text: &str) -> Option<String> {
    let root = parse(text);
    let ours = |node: &Node| {
        serde_json::from_str(&text[node.start..node.end]).is_ok_and(|value| is_ours(&value))
    };
    let hooks = root.member("hooks")?;
    for (event, groups) in hooks.children.iter().enumerate() {
        for (group, one) in groups.children.iter().enumerate() {
            let Some(all) = one.member("hooks") else { continue };
            let Some(ix) = all.children.iter().position(ours) else { continue };
            let last = |node: &Node| node.children.len() == 1;
            return Some(match (last(all), last(groups), last(hooks)) {
                (false, ..) => remove(text, all, ix),
                (true, false, _) => remove(text, groups, group),
                (true, true, false) => remove(text, hooks, event),
                (true, true, true) => {
                    let at = root.children.iter().rposition(|m| m.key.as_deref() == Some("hooks"));
                    remove(text, &root, at?)
                }
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "/opt/It's here/stardust";

    fn at(text: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude/settings.json");
        if let Some(text) = text {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
        (dir, path)
    }

    fn look(path: &Path) -> Found {
        Found::read(path.into(), PROGRAM.into()).unwrap()
    }

    const OWN: &str = r#"{
    "model": "opus",
    "big": 12345678901234567890.10,
    "hooks": {
        "Stop": [
            { "hooks": [ { "type": "command", "command": "stardust hook" } ] }
        ],
        "PreToolUse": [{"matcher":"Bash","hooks":[{"type":"command","command":"./guard.sh \"}\""}]}],
        "PostToolUse": []
    },
    "z":  [1,2 , 3]
}"#;

    #[test]
    fn turning_it_on_and_off_leaves_the_file_as_it_was() {
        let crlf = OWN.replace('\n', "\r\n");
        let cases = [
            OWN,
            &crlf,
            "{\n  \"model\": \"opus\"\n}\n",
            "{\"a\":1}",
            "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"x\"}]}]}}",
            "{ \"env\": { \"A\": \"ñ, { ] \\\\\" } }\n",
            "{}",
        ];
        for text in cases {
            let (_dir, path) = at(Some(text));
            assert_eq!(look(&path).watching, Watching::Off, "{text}");
            look(&path).turn(true).unwrap();
            let on = fs::read_to_string(&path).unwrap();
            assert_eq!(look(&path).watching, Watching::On, "{on}");
            let (mut before, mut after): (Value, Value) =
                (serde_json::from_str(text).unwrap(), serde_json::from_str(&on).unwrap());
            let own = after["hooks"]["Stop"][0]["hooks"][0]["command"].clone();
            if let Some(first) = before.pointer("/hooks/Stop/0/hooks/0/command") {
                assert_eq!(*first, own, "sus hooks van primero");
            }
            for value in [&mut before, &mut after] {
                value.as_object_mut().unwrap().remove("hooks");
            }
            assert_eq!(before, after);
            look(&path).turn(true).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), on, "otra vez no añade nada");
            look(&path).turn(false).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn it_is_written_in_the_style_of_the_file() {
        let (_dir, path) = at(None);
        let found = look(&path);
        found.turn(false).unwrap();
        assert!(!path.exists());
        found.turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let shown: Vec<_> = found.added().iter().map(|line| format!("  {line}")).collect();
        assert_eq!(text, format!("{{\n{}\n}}\n", shown.join("\n")), "se escribe lo enseñado");
        let (_dir, path) = at(Some(OWN));
        look(&path).turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\n        \"SessionEnd\": [{ \"hooks\""), "{text}");
        assert!(text.contains("\"big\": 12345678901234567890.10,"));
        assert!(!look(&path).added().iter().any(|line| line.contains("\"hooks\": {")));
    }

    #[test]
    fn an_old_or_broken_installation_is_noticed_and_repaired() {
        let (_dir, path) = at(Some("{}"));
        Found::read(path.clone(), "/old/stardust".into()).unwrap().turn(true).unwrap();
        assert_eq!(look(&path).watching, Watching::Stale);
        look(&path).turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(look(&path).watching, Watching::On);
        assert!(!text.contains("/old/"));
        fs::write(&path, text.replacen("\"SessionStart\"", "\"Other\"", 1)).unwrap();
        assert_eq!(look(&path).watching, Watching::Stale);
        look(&path).turn(false).unwrap();
        assert_eq!(look(&path).watching, Watching::Off);
        fs::write(&path, r#"{"disableAllHooks": true}"#).unwrap();
        assert!(look(&path).muted);
    }

    #[test]
    fn a_file_that_is_not_understood_is_left_alone() {
        let odd = [
            "{ // comentario\n}",
            "[]",
            "{\"hooks\": []}",
            "{\"hooks\": {\"Stop\": {}}}",
            "{\"hooks\": {\"Stop\": [{}]}}",
            "{\"a\": 1,}",
        ];
        for text in odd {
            let (_dir, path) = at(Some(text));
            assert!(Found::read(path.clone(), PROGRAM.into()).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let (_dir, path) = at(Some("{}"));
        let found = look(&path);
        fs::write(&path, "{\"new\": 1}").unwrap();
        assert!(found.turn(true).is_err(), "cambió mientras tanto");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"new\": 1}");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn links_and_permissions_stay() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (dir, path) = at(Some("{}"));
        let real = dir.path().join("dotfiles.json");
        fs::rename(&path, &real).unwrap();
        symlink(&real, &path).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        look(&path).turn(true).unwrap();
        assert!(path.is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("SessionStart"));
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
        fs::set_permissions(&real, fs::Permissions::from_mode(0o440)).unwrap();
        assert!(look(&path).turn(false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_command_never_fails_nor_speaks() {
        for program in [PROGRAM, "/bin/ls"] {
            let handler = handler(&EVENTS[0], Path::new(program));
            let command = handler["command"].as_str().unwrap();
            let ran = std::process::Command::new("sh").args(["-c", command]).output().unwrap();
            assert!(ran.status.success() && ran.stdout.is_empty() && ran.stderr.is_empty());
        }
    }
}
