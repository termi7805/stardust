//! Worktrees y fusiones. Contrato inicial; ver `docs/security.md`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use stardust_core::DiffStat;

#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
}

/// Worktree de un nodo. `base` es el commit de partida, ya con los predecesores fusionados.
#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    pub commit: String,
    pub diff: DiffStat,
}

impl Repo {
    /// Comprueba que es un repositorio y que existe la rama base.
    pub async fn open(root: &Path, base_branch: &str) -> Result<Self> {
        let _ = (root, base_branch);
        todo!()
    }

    pub async fn head_of(&self, branch: &str) -> Result<String> {
        let _ = (&self.root, branch);
        todo!()
    }

    /// Crea (o recrea) el worktree y fusiona en él los commits de los predecesores.
    pub async fn prepare(&self, path: &Path, branch: &str, parents: &[String]) -> Result<Worktree> {
        let _ = (path, branch, parents);
        todo!()
    }

    /// Guarda los cambios del nodo. Sin cambios devuelve el commit de partida.
    pub async fn commit(&self, worktree: &Worktree, message: &str) -> Result<Committed> {
        let _ = (worktree, message);
        todo!()
    }

    pub async fn diff_stat(&self, from: &str, to: &str) -> Result<DiffStat> {
        let _ = (from, to);
        todo!()
    }

    /// Diff unificado, cortado a `max_bytes`; el booleano indica si se cortó.
    pub async fn diff(&self, from: &str, to: &str, max_bytes: usize) -> Result<(String, bool)> {
        let _ = (from, to, max_bytes);
        todo!()
    }

    /// Fusiona `commit` en `base_branch` y devuelve el commit resultante. Nunca pisa cambios
    /// sin guardar del usuario.
    pub async fn merge_into_base(
        &self,
        base_branch: &str,
        commit: &str,
        message: &str,
    ) -> Result<String> {
        let _ = (base_branch, commit, message);
        todo!()
    }

    /// Elimina el worktree y su rama.
    pub async fn remove(&self, path: &Path, branch: &str) -> Result<()> {
        let _ = (path, branch);
        todo!()
    }
}
