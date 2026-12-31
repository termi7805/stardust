use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stardust_core::{Backend, Engine, PermissionMode, ProjectId, SessionId, UsageRead};
use stardust_texts::{Lang, set_lang};

use crate::{editors::OwnCommand, frame::Frame, review::Level, scale::Sizes};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    Es,
    En,
}

impl Language {
    pub fn apply(self) {
        set_lang(match self {
            Self::System => Lang::system(),
            Self::Es => Lang::Es,
            Self::En => Lang::En,
        });
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    #[default]
    Code,
    Preview,
    Both,
}

impl Reading {
    pub fn next(self) -> Self {
        match self {
            Self::Code => Self::Preview,
            Self::Preview => Self::Both,
            Self::Both => Self::Code,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub repo: String,
    pub project: Option<ProjectId>,
    pub recent: Vec<String>,
    pub engine: Engine,
    pub window: Frame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_window: Option<Frame>,
    pub path_notice_closed: bool,
    pub notifications_off: bool,
    pub pairs_off: bool,
    pub findings: bool,
    pub findings_from: Level,
    pub findings_off_code: bool,
    pub findings_off_tree: bool,
    pub finish_review_off: bool,
    pub watch_texts: bool,
    pub supplies_hint_off: bool,
    pub attended: BTreeSet<SessionId>,
    pub folded: BTreeSet<ProjectId>,
    pub changes_hidden: bool,
    pub markdown: Reading,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    pub editor_command: OwnCommand,
    pub side_width: Option<f32>,
    pub warned_modes: Vec<PermissionMode>,
    pub sizes: Sizes,
    pub usage: HashMap<Backend, UsageRead>,
}

fn path() -> Option<PathBuf> {
    Some(stardust_system::state().ok()?.join("app.json"))
}

impl Settings {
    pub fn load() -> Self {
        let text = path().and_then(|p| fs::read_to_string(p).ok());
        text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path().ok_or(io::ErrorKind::NotFound)?;
        write(&path, self)
    }
}

pub fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let real = fs::canonicalize(path);
    let path = real.as_deref().unwrap_or(path);
    let folder = path.parent().expect("la ruta tiene directorio");
    fs::create_dir_all(folder)?;
    let new = tempfile::Builder::new().prefix(".app-").tempfile_in(folder)?;
    serde_json::to_writer(new.as_file(), value)?;
    new.as_file().sync_all()?;
    new.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_never_empties_the_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nueva/app.json");
        let read = |path: &Path| -> Settings {
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        };
        let first = Settings { repo: "/uno".into(), ..Settings::default() };
        write(&path, &first).unwrap();
        let before = dir.path().join("antes.json");
        fs::hard_link(&path, &before).unwrap();

        let second = Settings { repo: "/dos".into(), changes_hidden: true, ..first.clone() };
        write(&path, &second).unwrap();
        assert_eq!(read(&path), second);
        assert_eq!(read(&before), first, "se escribe aparte y se cambia de una vez");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}
