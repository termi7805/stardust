use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use stardust_core::{Backend, Engine, ProjectId, SessionId, UsageRead};
use stardust_system::files::private_file;
use stardust_texts::{Lang, set_lang};

use crate::frame::Frame;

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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub repo: String,
    pub project: Option<ProjectId>,
    pub recent: Vec<String>,
    pub engine: Engine,
    pub window: Frame,
    pub path_notice_closed: bool,
    pub notifications_off: bool,
    pub attended: BTreeSet<SessionId>,
    pub folded: BTreeSet<ProjectId>,
    pub changes_hidden: bool,
    pub side_width: Option<f32>,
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
        fs::create_dir_all(path.parent().expect("la ruta tiene directorio"))?;
        let mut options = fs::OpenOptions::new();
        let file = private_file(options.write(true).create(true).truncate(true)).open(path)?;
        Ok(serde_json::to_writer(file, self)?)
    }
}
