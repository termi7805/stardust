use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use stardust_core::{Backend, Problem};

use super::{
    Place, Watching, folder,
    splice::{Node, append, parse, remove},
};
use crate::text::{Live, live};

const QUIET: &str = " >/dev/null 2>&1 || :";

pub struct Event {
    pub name: &'static str,
    pub matcher: Option<&'static str>,
    pub background: bool,
}

pub struct Hooks {
    pub backend: Backend,
    pub starts: &'static str,
    pub folder: (&'static str, &'static str),
    pub file: &'static str,
    pub arguments: &'static [&'static str],
    pub windows_args: bool,
    pub events: &'static [Event],
    pub note: Option<fn() -> Live>,
    pub warnings: fn(&Hooks, &Path, &Value) -> Vec<Live>,
}

impl Place for Hooks {
    fn backend(&self) -> Backend {
        self.backend
    }

    fn starts(&self) -> &'static str {
        self.starts
    }

    fn path(&self) -> Result<PathBuf, Problem> {
        Ok(folder(self.folder.0, self.folder.1)?.join(self.file))
    }

    fn read(&self, text: Option<&str>, program: &Path) -> Result<Watching, Live> {
        let ours = self.ours(&self.understood(or_empty(text))?);
        let wanted = self.events.iter().map(|event| {
            let matcher = event.matcher.map(str::to_owned);
            (event.name.to_owned(), matcher, self.handler(event, program))
        });
        let wanted: Vec<_> = wanted.collect();
        Ok(match ours.len() {
            0 => Watching::Off,
            _ if ours.len() == wanted.len() && wanted.iter().all(|one| ours.contains(one)) => {
                Watching::On
            }
            _ => Watching::Stale,
        })
    }

    fn note(&self) -> Option<Live> {
        self.note.map(|note| note())
    }

    fn warnings(&self, path: &Path, text: Option<&str>) -> Vec<Live> {
        let settings = serde_json::from_str(or_empty(text)).unwrap_or_default();
        (self.warnings)(self, path, &settings)
    }

    fn added(&self, text: Option<&str>, program: &Path) -> Vec<String> {
        let has = parse(or_empty(text)).member("hooks").is_some();
        let events = self.events.iter().enumerate().map(|(ix, event)| {
            let comma = if !has && ix + 1 < self.events.len() { "," } else { "" };
            format!("{}{comma}", self.event_line(event, program))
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

    fn turned(&self, text: Option<&str>, program: &Path, on: bool) -> Result<String, Live> {
        let mut text = self.cleared(or_empty(text));
        if on {
            text = self.filled(text, program);
        }
        self.understood(&text)?;
        Ok(text)
    }
}

impl Hooks {
    fn understood(&self, text: &str) -> Result<Value, Live> {
        let (agent, file) = (self.backend.label(), self.file);
        let value: Value = serde_json::from_str(text)
            .map_err(|e| live!(watching.not_understood, agent = agent, file = file, error = e))?;
        let odd = || live!(watching.odd, agent = agent, file = file);
        let hooks = match value.as_object().ok_or_else(odd)?.get("hooks") {
            Some(hooks) => hooks.as_object().ok_or_else(odd)?,
            None => return Ok(value),
        };
        let well = |groups: &Value| {
            groups.as_array().is_some_and(|groups| {
                groups.iter().all(|group| group.get("hooks").is_some_and(Value::is_array))
            })
        };
        if self.events.iter().filter_map(|event| hooks.get(event.name)).all(well) {
            Ok(value)
        } else {
            Err(odd())
        }
    }

    fn handler(&self, event: &Event, program: &Path) -> Value {
        let program = program.display().to_string();
        let mut handler = json!({ "type": "command" });
        let fields = handler.as_object_mut().expect("es un objeto");
        if cfg!(windows) && self.windows_args {
            fields.insert("command".into(), program.into());
            fields.insert("args".into(), json!(self.arguments));
        } else {
            let quoted = match cfg!(windows) {
                true => format!("\"{program}\""),
                false => format!("'{}'", program.replace('\'', r"'\''")),
            };
            fields.insert("command".into(), format!("{quoted}{}", self.ending()).into());
        }
        match event.background {
            true => fields.insert("async".into(), true.into()),
            false => fields.insert("timeout".into(), 2.into()),
        };
        handler
    }

    fn ending(&self) -> String {
        let quiet = if cfg!(windows) { "" } else { QUIET };
        format!(" {}{quiet}", self.arguments.join(" "))
    }

    fn is_ours(&self, handler: &Value) -> bool {
        let Some(command) = handler.get("command").and_then(Value::as_str) else { return false };
        let quote = if cfg!(windows) { '"' } else { '\'' };
        let quoted = command.strip_suffix(&self.ending()).and_then(|path| path.strip_prefix(quote));
        let program = match quoted.and_then(|path| path.strip_suffix(quote)) {
            Some(path) => path,
            None if handler.get("args") == Some(&json!(self.arguments)) => command,
            None => return false,
        };
        let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
        name.strip_suffix(".exe").unwrap_or(name) == "stardust"
    }

    fn ours(&self, value: &Value) -> Vec<(String, Option<String>, Value)> {
        let events = value.get("hooks").and_then(Value::as_object).into_iter().flatten();
        let groups = events.flat_map(|(event, groups)| {
            groups.as_array().into_iter().flatten().map(move |group| (event, group))
        });
        let ours = groups.flat_map(|(event, group)| {
            let matcher = group.get("matcher").and_then(Value::as_str).map(str::to_owned);
            let all = group.get("hooks").and_then(Value::as_array).into_iter().flatten();
            all.filter(|handler| self.is_ours(handler))
                .map(move |handler| (event.clone(), matcher.clone(), handler.clone()))
        });
        ours.collect()
    }

    pub fn places(&self, value: &Value) -> Vec<((String, usize, usize), Value)> {
        let mut all = vec![];
        let events = value.get("hooks").and_then(Value::as_object).into_iter().flatten();
        for (event, groups) in events {
            for (group, one) in groups.as_array().into_iter().flatten().enumerate() {
                let handlers = one.get("hooks").and_then(Value::as_array).into_iter().flatten();
                for (ix, handler) in handlers.enumerate().filter(|(_, h)| self.is_ours(h)) {
                    all.push(((event.clone(), group, ix), handler.clone()));
                }
            }
        }
        all
    }

    fn group_line(&self, event: &Event, program: &Path) -> String {
        let handler = self.handler(event, program);
        let known = ["type", "command", "args", "async", "timeout"];
        let fields =
            known.iter().filter_map(|key| Some(format!("\"{key}\": {}", handler.get(key)?)));
        let fields = fields.collect::<Vec<_>>().join(", ");
        let matcher = event.matcher.map(|matcher| format!("\"matcher\": \"{matcher}\", "));
        format!("{{ {}\"hooks\": [{{ {fields} }}] }}", matcher.unwrap_or_default())
    }

    fn event_line(&self, event: &Event, program: &Path) -> String {
        format!("\"{}\": [{}]", event.name, self.group_line(event, program))
    }

    fn filled(&self, mut text: String, program: &Path) -> String {
        for event in self.events {
            let root = parse(&text);
            text = match root.member("hooks") {
                None => {
                    let line = format!("  {}", self.event_line(event, program));
                    append(&text, &root, &["\"hooks\": {".to_owned(), line, "}".to_owned()])
                }
                Some(hooks) => match hooks.member(event.name) {
                    None => append(&text, hooks, &[self.event_line(event, program)]),
                    Some(groups) => append(&text, groups, &[self.group_line(event, program)]),
                },
            };
        }
        text
    }

    fn cleared(&self, text: &str) -> String {
        let mut text = text.to_owned();
        while let Some(shorter) = self.without_one(&text) {
            text = shorter;
        }
        text
    }

    fn without_one(&self, text: &str) -> Option<String> {
        let root = parse(text);
        let ours = |node: &Node| {
            serde_json::from_str(&text[node.start..node.end])
                .is_ok_and(|value| self.is_ours(&value))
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
                        let at =
                            root.children.iter().rposition(|m| m.key.as_deref() == Some("hooks"));
                        remove(text, &root, at?)
                    }
                });
            }
        }
        None
    }
}

fn or_empty(text: Option<&str>) -> &str {
    text.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        super::{Found, claude},
        *,
    };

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
        Found::read(&claude::HOOKS, path.into(), PROGRAM.into()).unwrap()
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
        Found::read(&claude::HOOKS, path.clone(), "/old/stardust".into())
            .unwrap()
            .turn(true)
            .unwrap();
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
        assert!(!look(&path).warnings.is_empty());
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
            assert!(Found::read(&claude::HOOKS, path.clone(), PROGRAM.into()).is_err(), "{text}");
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
            let handler = claude::HOOKS.handler(&claude::HOOKS.events[0], Path::new(program));
            let command = handler["command"].as_str().unwrap();
            let ran = std::process::Command::new("sh").args(["-c", command]).output().unwrap();
            assert!(ran.status.success() && ran.stdout.is_empty() && ran.stderr.is_empty());
        }
    }
}
