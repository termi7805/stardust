use std::{
    fmt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Engine, MAX_FIXES, PermissionMode, WorktreeId, is_deceptive};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u32);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityDefault {
    #[default]
    Off,
    UpTo(u8),
}

impl SecurityDefault {
    pub fn attempts(self) -> Option<u8> {
        match self {
            Self::Off => None,
            Self::UpTo(attempts) => Some(attempts),
        }
    }

    pub fn valid(self) -> bool {
        self.attempts().is_none_or(|attempts| attempts <= MAX_FIXES)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectDefaults {
    pub setup: String,
    pub check: String,
    pub start: String,
    pub engine: Option<Engine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityDefault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
}

impl ProjectDefaults {
    pub const MAX_COMMAND_BYTES: usize = 4 * 1024;

    pub fn valid(&self) -> bool {
        let command = |c: &str| {
            c.len() <= Self::MAX_COMMAND_BYTES && !c.chars().any(|c| c != '\n' && is_deceptive(c))
        };
        command(&self.setup)
            && command(&self.check)
            && command(&self.start)
            && self.engine.as_ref().is_none_or(Engine::valid)
            && self.security.is_none_or(SecurityDefault::valid)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub repo: PathBuf,
    pub created_at: u64,
    #[serde(default)]
    pub defaults: ProjectDefaults,
}

impl Project {
    pub fn owns(&self, repo: &Path) -> bool {
        self.repo == repo
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Place {
    Project { project: ProjectId },
    Folder { repo: PathBuf },
    Worktree { worktree: WorktreeId },
}
