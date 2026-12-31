use std::{
    env,
    path::{Path, PathBuf},
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use stardust_core::{Backend, Problem};

use super::{Place, Watching, folder, shown};
use crate::text::{Live, live};

const CONFIG: &str = "OPENCODE_CONFIG_DIR";
const FILE: &str = "plugins/stardust.js";
const PLUGIN: &str = include_str!("opencode.js");
const PROGRAM: &str = "PROGRAM";
const MARK: &str =
    "// Stardust wrote this file and deletes it when you turn OpenCode off in its settings. ";

pub struct Opencode;

impl Place for Opencode {
    fn backend(&self) -> Backend {
        Backend::Opencode
    }

    fn starts(&self) -> &'static str {
        "opencode run"
    }

    fn path(&self) -> Result<PathBuf, Problem> {
        let own = env::var_os(CONFIG).filter(|own| !own.is_empty()).map(PathBuf::from);
        let config = match own {
            Some(own) => own,
            None => folder("XDG_CONFIG_HOME", ".config")?.join("opencode"),
        };
        Ok(config.join(FILE))
    }

    fn read(&self, text: Option<&str>, program: &Path) -> Result<Watching, Live> {
        Ok(match text {
            None => Watching::Off,
            Some(text) if text == wanted(program) => Watching::On,
            Some(text) if is_ours(text) => Watching::Stale,
            Some(_) => {
                let agent = self.backend().label();
                let path =
                    self.path().map_err(|e| live!(watching.unread, agent = agent, error = e))?;
                return Err(live!(watching.not_ours, path = shown(&path)));
            }
        })
    }

    fn note(&self) -> Option<Live> {
        None
    }

    fn warnings(&self, _: &Path, _: Option<&str>) -> Vec<Live> {
        vec![]
    }

    fn whole(&self) -> bool {
        true
    }

    fn added(&self, _: Option<&str>, program: &Path) -> Vec<String> {
        wanted(program).lines().map(Into::into).collect()
    }

    fn turned(&self, text: Option<&str>, program: &Path, on: bool) -> Result<Option<String>, Live> {
        self.read(text, program)?;
        Ok(on.then(|| wanted(program)))
    }
}

fn wanted(program: &Path) -> String {
    let program = Value::from(program.display().to_string()).to_string();
    let plugin = PLUGIN.replacen(PROGRAM, &program, 1);
    format!("{MARK}{}\n{plugin}", fingerprint(&plugin))
}

fn is_ours(text: &str) -> bool {
    let marked = text.strip_prefix(MARK).and_then(|text| text.split_once('\n'));
    marked.is_some_and(|(mark, plugin)| mark == fingerprint(plugin))
}

fn fingerprint(plugin: &str) -> String {
    let digest = Sha256::digest(plugin);
    digest.iter().take(8).fold(String::new(), |text, byte| format!("{text}{byte:02x}"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::Found, *};

    const HERE: &str = "/opt/It's \"here\"\\now/stardust";

    fn at(text: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode").join(FILE);
        if let Some(text) = text {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
        (dir, path)
    }

    fn look(path: &Path) -> Found {
        Found::read(&Opencode, path.into(), HERE.into()).unwrap()
    }

    #[test]
    fn turning_it_on_and_off_creates_and_deletes_only_its_file() {
        let (_dir, path) = at(None);
        look(&path).turn(false).unwrap();
        assert!(!path.exists() && look(&path).watching == Watching::Off);
        look(&path).turn(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(look(&path).watching, Watching::On);
        assert_eq!(text, look(&path).added().join("\n") + "\n", "se enseña lo que se escribe");
        let other = path.with_file_name("mine.js");
        fs::write(&other, "export default {}").unwrap();
        look(&path).turn(true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        look(&path).turn(false).unwrap();
        assert!(!path.exists() && other.exists());
    }

    #[test]
    fn the_program_is_written_as_text_whatever_its_path_has() {
        let text = wanted(Path::new(HERE));
        let line = text.lines().find_map(|line| line.strip_prefix("const program = ")).unwrap();
        assert_eq!(serde_json::from_str::<String>(line).unwrap(), HERE);
        assert!(PLUGIN.matches(PROGRAM).count() == 1 && !text.contains(PROGRAM));
    }

    #[test]
    fn another_copy_or_version_of_stardust_is_noticed_and_replaced() {
        let old = "export default { id: \"stardust\", setup() {} }\n";
        let old = format!("{MARK}{}\n{old}", fingerprint(old));
        for text in [wanted(Path::new("/old/stardust")), old] {
            let (_dir, path) = at(Some(&text));
            assert_eq!(look(&path).watching, Watching::Stale);
            look(&path).turn(true).unwrap();
            assert_eq!(look(&path).watching, Watching::On);
            fs::write(&path, &text).unwrap();
            look(&path).turn(false).unwrap();
            assert!(!path.exists());
        }
    }

    #[test]
    fn what_is_not_ours_or_was_changed_is_left_alone() {
        let ours = wanted(Path::new(HERE));
        let touched = ours.replacen("const names", "const mine = 1\nconst names", 1);
        for text in ["", "export default {}", &touched, &ours.replace(MARK, "// "), &(ours + "\n")]
        {
            let (_dir, path) = at(Some(text));
            assert!(Found::read(&Opencode, path.clone(), HERE.into()).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let (_dir, path) = at(None);
        let off = look(&path);
        off.turn(true).unwrap();
        let on = look(&path);
        fs::write(&path, "mine").unwrap();
        assert!(on.turn(false).is_err() && off.turn(true).is_err(), "cambió mientras tanto");
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
    }
}
