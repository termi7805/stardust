//! GitHub mediante `gh`, fuera del sandbox y con la sesión del usuario. Contrato inicial.

use std::path::Path;

use anyhow::Result;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub title: String,
    pub body: String,
    pub url: String,
}

pub struct PullRequest<'a> {
    /// Exactamente el commit aprobado.
    pub commit: &'a str,
    /// Rama nueva en el remoto; nunca la base.
    pub branch: &'a str,
    pub base: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

/// Lee una issue del repositorio de `origin`. El texto no es de confianza.
pub async fn read_issue(repo: &Path, number: u64) -> Result<Issue> {
    let _ = (repo, number);
    anyhow::bail!("leer issues aún no está disponible")
}

/// Sube el commit y abre un pull request en borrador. Devuelve su URL. Repetirla tras un fallo a
/// medias termina el trabajo en vez de duplicarlo.
pub async fn open_pull_request(repo: &Path, request: PullRequest<'_>) -> Result<String> {
    let _ = (repo, request);
    anyhow::bail!("abrir pull requests aún no está disponible")
}
