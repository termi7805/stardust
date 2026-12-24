//! Proyectos: se guardan en el momento, y quitar uno no borra nada de su carpeta.

use stardust_core::{Place, Project, ProjectId};
use stardust_runtime::git::OWN;

use super::*;

const MAX_PROJECTS: usize = 200;
const MAX_NAME_CHARS: usize = 80;

pub(super) fn project_name(name: &str) -> Result<String> {
    let name = visible_line(name.trim());
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        bail!("el nombre del proyecto debe tener entre 1 y {MAX_NAME_CHARS} caracteres");
    }
    Ok(name)
}

impl<B: Backend> Engine<B> {
    /// Comprueba que la carpeta es un repositorio en el que se podría abrir una sesión.
    pub(super) fn create_project(&self, respond: Responder, name: String, repo: PathBuf) {
        let name = match project_name(&name) {
            Ok(name) => name,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { Ok(open_repo(&*backend, &repo, None).await?.0) };
            let result = guard(limited(READ_LIMIT, "abrir el repositorio", work)).await;
            let _ = tx.send(Msg::ProjectChecked { respond, name, result }).await;
        });
    }

    pub(super) fn project_checked(
        &mut self,
        respond: Responder,
        name: String,
        repo: Result<PathBuf>,
    ) {
        let created = repo.and_then(|repo| {
            self.ensure_new_project(&repo)?;
            let project = self.store.add_project(name, repo, now_ms())?;
            let id = project.id;
            self.projects.insert(id, project.clone());
            self.broadcast(|| ServerMessage::Project { project });
            Ok(Reply::ProjectCreated { project: id })
        });
        respond.send(created.map_err(|e| format!("{e:#}")));
    }

    pub(super) fn ensure_new_project(&self, repo: &Path) -> Result<()> {
        if let Some(same) = self.projects.values().find(|p| p.repo == repo) {
            bail!("esa carpeta ya es del proyecto «{}»", same.name);
        }
        if self.projects.len() >= MAX_PROJECTS {
            bail!("hay demasiados proyectos: quita alguno");
        }
        Ok(())
    }

    pub(super) fn rename_project(&mut self, id: ProjectId, name: &str) -> Result<()> {
        let mut project = self.project(id)?.clone();
        project.name = project_name(name)?;
        self.store.rename_project(id, &project.name)?;
        self.projects.insert(id, project.clone());
        self.broadcast(|| ServerMessage::Project { project });
        Ok(())
    }

    /// Sus sesiones siguen, como independientes.
    pub(super) fn remove_project(&mut self, id: ProjectId) -> Result<()> {
        self.project(id)?;
        self.store.remove_project(id)?;
        self.projects.remove(&id);
        self.release_sessions();
        self.broadcast(|| ServerMessage::ProjectRemoved { project: id });
        Ok(())
    }

    pub(super) fn project(&self, id: ProjectId) -> Result<&Project> {
        self.projects.get(&id).with_context(|| format!("no existe el proyecto {id}"))
    }

    pub(super) fn read_branches(&self, respond: Responder, place: Place) {
        let repo = match self.repo_of(place) {
            Ok((_, repo)) => repo,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        let backend = self.backend.clone();
        spawn_local(async move {
            let work = async {
                let repo = repo.canonicalize().context("no se puede abrir el repositorio")?;
                let branches = backend.branches(&repo).await?;
                // Sin rama activa, por ejemplo a mitad de un rebase, aún se puede elegir otra.
                Ok(Reply::Branches { current: backend.current_branch(&repo).ok(), branches })
            };
            let reply = limited(READ_LIMIT, "leer las ramas", work).await;
            respond.send(reply.map_err(|e| format!("{e:#}")));
        });
    }

    pub(super) fn repo_of(&self, place: Place) -> Result<(Option<ProjectId>, PathBuf)> {
        Ok(match place {
            Place::Project { project } => (Some(project), self.project(project)?.repo.clone()),
            Place::Folder { repo } => (None, repo),
        })
    }
}

/// Ruta real del repositorio, la rama pedida o la activa, y la cabeza de esta.
pub(super) async fn open_repo<B: Backend>(
    backend: &B,
    repo: &Path,
    base: Option<String>,
) -> Result<(PathBuf, String, String)> {
    let repo = repo.canonicalize().context("no se puede abrir el repositorio")?;
    let branch = match base {
        Some(base) if base.starts_with(OWN) => bail!("{base} es una rama de trabajo de Stardust"),
        Some(base) => base,
        None => backend.current_branch(&repo)?,
    };
    let head = backend.head(&Target { repo: repo.clone(), base: branch.clone() }).await?;
    Ok((repo, branch, head))
}
