use std::{
    fs::File,
    io::{Read, Seek},
    path::PathBuf,
    thread,
    time::Duration,
};

use async_channel::Receiver;
use serde::{Deserialize, Serialize};
use stardust_system::editor::{self, Choice, Running, Search, Spot, Trouble};
use stardust_texts::t;

use crate::{
    files::{Reach, Root},
    settings::Settings,
    text::{LINE_CHARS, Live, NAME_CHARS, clean, live},
};

pub const OWN: &str = "own";
const PATIENCE: Duration = Duration::from_secs(5);
const MOST_TOLD: u64 = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub root: Root,
    pub path: PathBuf,
    pub reach: Reach,
    pub line: Option<usize>,
}

impl Ask {
    pub fn folder(root: Root) -> Self {
        Self::new(root, PathBuf::new(), None)
    }

    pub fn new(root: Root, path: PathBuf, line: Option<usize>) -> Self {
        Self { root, path, reach: Reach::Project, line }
    }

    fn name(&self) -> String {
        let whole = self.root.join(&self.path);
        clean(&whole.file_name().unwrap_or(whole.as_os_str()).to_string_lossy(), NAME_CHARS)
    }
}

pub fn chosen(settings: &Settings) -> Option<Choice> {
    let id = settings.editor.clone()?;
    if id != OWN {
        return Some(Choice::Known(id));
    }
    let OwnCommand { program, args } = settings.editor_command.clone();
    (!program.trim().is_empty()).then_some(Choice::Own { program, args })
}

pub fn open(ask: Ask, choice: Choice, fences: Vec<PathBuf>) -> Receiver<Live> {
    let (tx, rx) = async_channel::bounded(1);
    let name = ask.name();
    let told = move |why: String| {
        let name = name.clone();
        live!(editor.not_opened, name = name, why = why)
    };
    let run = {
        let (tx, told) = (tx.clone(), told.clone());
        move || match launch(&ask, &choice, fences) {
            Ok((mut running, mut errors)) => {
                if let Err(trouble) = running.settle(PATIENCE) {
                    let _ = tx.send_blocking(told(worded(&trouble, &first_line(&mut errors))));
                }
                drop((tx, errors));
                running.end();
            }
            Err(why) => drop(tx.send_blocking(told(why))),
        }
    };
    if let Err(error) = thread::Builder::new().name("editor".into()).spawn(run) {
        let _ = tx.try_send(told(error.to_string()));
    }
    rx
}

fn launch(ask: &Ask, choice: &Choice, fences: Vec<PathBuf>) -> Result<(Running, File), String> {
    let (path, folder) = ask.root.place(&ask.path, ask.reach).map_err(|why| why.to_string())?;
    let spot = Spot { path: &path, folder, line: ask.line };
    let said = |trouble: Trouble| worded(&trouble, "");
    let command = Search::here(fences).command(choice, &spot).map_err(said)?;
    let errors = tempfile::tempfile().map_err(|e| e.to_string())?;
    let running = editor::start(command, errors.try_clone().map_err(|e| e.to_string())?);
    Ok((running.map_err(said)?, errors))
}

fn first_line(errors: &mut File) -> String {
    let mut told = vec![];
    let read = errors.rewind().and_then(|()| errors.take(MOST_TOLD).read_to_end(&mut told));
    let text = String::from_utf8_lossy(&told);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty() && read.is_ok());
    clean(line.unwrap_or_default(), LINE_CHARS)
}

pub fn worded(trouble: &Trouble, reason: &str) -> String {
    let shown = |path: &PathBuf| clean(&path.to_string_lossy(), NAME_CHARS);
    match trouble {
        Trouble::Gone { editor: Some(editor) } => t!(editor.gone, editor = editor),
        Trouble::Gone { editor: None } => t!(editor.unknown).into(),
        Trouble::Missing { program } => t!(editor.missing, program = clean(program, NAME_CHARS)),
        Trouble::Relative => t!(editor.relative).into(),
        Trouble::Script { program } => t!(editor.script, program = shown(program)),
        Trouble::Fenced { program } => t!(editor.fenced, program = shown(program)),
        Trouble::OnlyFiles { editor } => t!(editor.only_files, editor = editor),
        Trouble::BadName => t!(editor.bad_name).into(),
        Trouble::NotStarted { program, error } => {
            t!(editor.not_started, program = shown(program), error = error)
        }
        Trouble::Closed { status } => {
            let code = status.code().map(|code| t!(editor.code, code = code));
            let status = code.unwrap_or_else(|| status.to_string());
            match reason {
                "" => t!(editor.closed, status = status),
                _ => t!(editor.closed_because, status = status, reason = reason),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::Path,
        time::Instant,
    };

    use tempfile::TempDir;

    use super::*;

    fn stage() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("repo/inner")).unwrap();
        fs::write(dir.path().join("repo/a.rs"), "a\nb\n").unwrap();
        fs::write(dir.path().join("secret"), "x").unwrap();
        symlink(dir.path().join("secret"), dir.path().join("repo/out")).unwrap();
        symlink("a.rs", dir.path().join("repo/near")).unwrap();
        dir
    }

    fn program(dir: &Path, name: &str, body: &str) -> Choice {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let args = vec!["{line}".into(), "{path}".into()];
        Choice::Own { program: path.display().to_string(), args }
    }

    fn told(dir: &Path, path: &str, reach: Reach, choice: Choice) -> Option<String> {
        let root = Root::new(dir.join("repo"));
        let ask = Ask { reach, ..Ask::new(root.clone(), path.into(), Some(2)) };
        let fences = vec![root.path().to_owned()];
        open(ask, choice, fences).recv_blocking().ok().map(|told| told.to_string())
    }

    #[test]
    fn what_opens_is_what_the_viewer_would_show() {
        let dir = stage();
        let base = dir.path().canonicalize().unwrap();
        let noted = base.join("noted");
        let note = format!("printf '%s\\n' \"$@\" > '{}'", noted.display());
        let choice = program(&base, "editor", &note);
        let opened = |path: &str, reach| {
            let _ = fs::remove_file(&noted);
            let told = told(&base, path, reach, choice.clone());
            (fs::read_to_string(&noted).ok(), told)
        };
        let args =
            |line: usize, path: &str| Some(format!("{line}\n{}\n", base.join(path).display()));
        assert_eq!(opened("a.rs", Reach::Project), (args(2, "repo/a.rs"), None));
        assert_eq!(opened("near", Reach::Project), (args(2, "repo/a.rs"), None));
        assert_eq!(opened("inner", Reach::Project), (args(1, "repo/inner"), None));
        assert_eq!(opened("", Reach::Project), (args(1, "repo"), None));
        for path in ["out", "../secret"] {
            let (noted, told) = opened(path, Reach::Project);
            assert!(noted.is_none(), "{path}");
            assert!(told.unwrap().contains(base.join("secret").to_str().unwrap()), "{path}");
        }
        assert_eq!(opened("out", Reach::Anywhere), (args(2, "secret"), None));
        let (noted, told) = opened("gone.rs", Reach::Project);
        assert!(noted.is_none() && told.unwrap().contains(t!(files.missing)));
    }

    #[test]
    fn what_goes_wrong_is_told_with_its_reason() {
        let dir = stage();
        let base = dir.path();
        let told = |choice| told(base, "a.rs", Reach::Project, choice).unwrap();
        let closed = told(program(base, "closes", "echo >&2; echo 'no display' >&2; exit 4"));
        assert!(closed.contains("a.rs") && closed.contains("no display"), "{closed}");
        assert!(closed.contains('4'), "{closed}");
        let nowhere = Choice::Own { program: "no-such-editor".into(), args: vec![] };
        assert!(told(nowhere).contains("no-such-editor"));
        let inside = program(&base.join("repo"), "code", "exit 0");
        let repo = base.join("repo/code").display().to_string();
        assert!(told(inside).contains(&t!(editor.fenced, program = repo)));
        assert!(told(Choice::Known("later".into())).contains(t!(editor.unknown)));
    }

    #[test]
    fn an_editor_that_stays_open_tells_nothing() {
        let dir = stage();
        let start = Instant::now();
        let choice = program(dir.path(), "stays", "sleep 6; exit 1");
        assert_eq!(told(dir.path(), "a.rs", Reach::Project, choice), None);
        assert!(start.elapsed() >= PATIENCE);
    }

    #[test]
    fn the_choice_comes_from_the_settings_and_old_ones_still_open() {
        let read = |text: &str| serde_json::from_str::<Settings>(text).unwrap();
        let old = read(r#"{"repo":"/uno","pairs_off":true}"#);
        assert!(old.pairs_off && chosen(&old).is_none());
        let known = read(r#"{"editor":"zed"}"#);
        assert_eq!(chosen(&known), Some(Choice::Known("zed".into())));
        assert_eq!(chosen(&read(r#"{"editor":"own"}"#)), None, "there is no command yet");
        let own = Settings {
            editor: Some(OWN.into()),
            editor_command: OwnCommand { program: "my editor".into(), args: vec!["{path}".into()] },
            ..Settings::default()
        };
        let again = read(&serde_json::to_string(&own).unwrap());
        assert_eq!(again, own);
        let args = vec!["{path}".into()];
        assert_eq!(chosen(&again), Some(Choice::Own { program: "my editor".into(), args }));
    }
}
