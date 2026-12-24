//! Proyecto: un repositorio con nombre propio que agrupa sesiones.

use std::{fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u32);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P-{:02}", self.0)
    }
}

/// Existe aunque no tenga sesiones. Dos proyectos no comparten repositorio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub repo: PathBuf,
    pub created_at: u64,
}

/// Dónde se abre una sesión: en un proyecto, o en una carpeta sin pertenecer a ninguno.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Place {
    Project { project: ProjectId },
    Folder { repo: PathBuf },
}
