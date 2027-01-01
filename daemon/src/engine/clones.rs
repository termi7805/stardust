use stardust_core::{GithubRepo, protocol::CloneStage};

use stardust_runtime::problem::describe;

use super::{
    projects::{open_repo, project_name},
    *,
};

const MAX_CLONES: usize = 3;

pub enum CloneMsg {
    Progress { dest: PathBuf, stage: CloneStage, percent: u8 },
    Ended { respond: Responder, name: String, dest: PathBuf, result: Result<PathBuf> },
}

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
            Err(e) => return respond.send(Err(failure(e))),
        };
        let cancel = CancellationToken::new();
        self.clones.insert(dest.clone(), cancel.clone());
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let (target, updates) = (dest.clone(), tx.clone());
            let result = guard(async move {
                let progress = |stage, percent| {
                    let dest = target.clone();
                    let msg = CloneMsg::Progress { dest, stage, percent };
                    let _ = updates.try_send(Msg::Clone(msg));
                };
                backend.clone_repo(&repo, &target, &progress, &cancel).await?;
                let open = async { Ok(open_repo(&*backend, &target, None).await?.0) };
                limited(READ_LIMIT, Action::OpenRepository, open)
                    .await
                    .because(Problem::ClonedUnusable { path: (&target).into() })
            });
            let result = result.await;
            let _ = tx.send(Msg::Clone(CloneMsg::Ended { respond, name, dest, result })).await;
        });
    }

    fn check_clone(&self, name: &str, source: &str, dest: &Path) -> Result<GithubRepo> {
        project_name(name)?;
        let repo = GithubRepo::parse(source)?;
        if self.clones.contains_key(dest) {
            bail!(Problem::AlreadyCloning);
        }
        if self.clones.len() >= MAX_CLONES {
            bail!(Problem::TooManyClones);
        }
        self.ensure_new_project(&files::real(dest).unwrap_or_else(|_| dest.into()))?;
        Ok(repo)
    }

    pub(super) fn clone_msg(&mut self, msg: CloneMsg) {
        match msg {
            CloneMsg::Progress { dest, stage, percent } => {
                self.broadcast(|| ServerMessage::Cloning { dest, stage, percent });
            }
            CloneMsg::Ended { respond, name, dest, result } => {
                let cancelled = self.clones.remove(&dest).is_some_and(|c| c.is_cancelled());
                match &result {
                    Ok(_) => {
                        let notice = Notice::Cloned { path: (&dest).into() };
                        self.event(Subject::System, EventKind::System, notice);
                    }
                    Err(_) if cancelled => {}
                    Err(e) => {
                        let problem = Problem::NotCloned { path: (&dest).into() };
                        let notice = Notice::Failed(describe(e).under(problem));
                        self.event(Subject::System, EventKind::Fault, notice);
                    }
                }
                self.project_checked(respond, name, result);
            }
        }
    }

    pub(super) fn cancel_clone(&self, dest: &Path) -> Result<()> {
        self.clones.get(dest).because(Problem::NoClone)?.cancel();
        Ok(())
    }
}
