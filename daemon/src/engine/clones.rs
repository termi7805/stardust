//! Proyectos clonados de GitHub. El estado de cada clonación vive solo mientras dura.

use stardust_core::{GithubRepo, protocol::CloneStage};

use super::{
    projects::{open_repo, project_name},
    *,
};

const MAX_CLONES: usize = 3;

pub enum CloneMsg {
    Progress { dest: PathBuf, stage: CloneStage, percent: u8 },
    Ended { respond: Responder, name: String, dest: PathBuf, result: Result<PathBuf> },
}

/// Las clonaciones en marcha, por destino.
pub type Clones = HashMap<PathBuf, CancellationToken>;

impl<B: Backend> Engine<B> {
    pub(super) fn clone_project(
        &mut self,
        respond: Responder,
        name: String,
        source: &str,
        dest: PathBuf,
    ) {
        let repo = match self.check_clone(&name, source, &dest) {
            Ok(repo) => repo,
            Err(e) => return respond.send(Err(format!("{e:#}"))),
        };
        let cancel = CancellationToken::new();
        self.clones.insert(dest.clone(), cancel.clone());
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let (target, updates) = (dest.clone(), tx.clone());
            let result = guard(async move {
                let progress = |stage, percent| {
                    // Si el motor va cargado, uno perdido no importa: vendrá otro.
                    let dest = target.clone();
                    let msg = CloneMsg::Progress { dest, stage, percent };
                    let _ = updates.try_send(Msg::Clone(msg));
                };
                backend.clone_repo(&repo, &target, &progress, &cancel).await?;
                let open = async { Ok(open_repo(&*backend, &target, None).await?.0) };
                // Lo ya clonado está completo: no se borra porque aquí no se pueda usar.
                limited(READ_LIMIT, "abrir el repositorio", open).await.with_context(|| {
                    format!("se ha clonado en {}, pero no se puede usar", target.display())
                })
            });
            let result = result.await;
            let _ = tx.send(Msg::Clone(CloneMsg::Ended { respond, name, dest, result })).await;
        });
    }

    /// Lo que se puede saber antes de descargar nada.
    fn check_clone(&self, name: &str, source: &str, dest: &Path) -> Result<GithubRepo> {
        project_name(name)?;
        let repo = GithubRepo::parse(source).map_err(|e| anyhow!(e))?;
        if self.clones.contains_key(dest) {
            bail!("ya se está clonando en esa carpeta");
        }
        if self.clones.len() >= MAX_CLONES {
            bail!("hay demasiadas clonaciones en marcha: espera a que acabe alguna");
        }
        self.ensure_new_project(dest)?;
        Ok(repo)
    }

    pub(super) fn clone_msg(&mut self, msg: CloneMsg) {
        match msg {
            CloneMsg::Progress { dest, stage, percent } => {
                self.broadcast(|| ServerMessage::Cloning { dest, stage, percent });
            }
            CloneMsg::Ended { respond, name, dest, result } => {
                let cancelled = self.clones.remove(&dest).is_some_and(|c| c.is_cancelled());
                // Quien la pidió puede haberse ido: queda dicho en los eventos.
                match &result {
                    Ok(_) => {
                        let text = format!("repositorio clonado en {}", dest.display());
                        self.event(None, None, EventKind::System, &text);
                    }
                    Err(_) if cancelled => {}
                    Err(e) => {
                        let text = format!("no se pudo clonar en {}: {e:#}", dest.display());
                        self.event(None, None, EventKind::Fault, &text);
                    }
                }
                self.project_checked(respond, name, result);
            }
        }
    }

    pub(super) fn cancel_clone(&self, dest: &Path) -> Result<()> {
        self.clones.get(dest).context("no hay ninguna clonación en marcha ahí")?.cancel();
        Ok(())
    }
}
